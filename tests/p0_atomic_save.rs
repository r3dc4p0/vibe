//! P0 regressions for the atomic-save primitive.
//!
//! `filesystem::save` writes a sibling temp file and renames it over the
//! resolved target. These tests pin the integrity boundaries:
//!
//! * a target with multiple hard links is refused before any temp is created;
//! * a dangling symlink is followed to a new target while the link survives;
//! * symlink cycles fail without replacing any link;
//! * UTF-16/BOM/CRLF, valid symlinks, permission preservation and temp cleanup
//!   remain locked.
//!
//! Stage-failure injection (open/write/flush/chmod/sync/rename/dir-sync) lives
//! in the `filesystem` unit tests, where the production-identical helper can be
//! scripted without root, permissions or sleeps.

mod common;

use std::fs;
use std::path::Path;

use common::*;
use vibe::filesystem::{self, Encoding, Eol};

fn utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

#[test]
fn atomic_save_preserves_utf16le_bom_and_crlf() {
    let scratch = Scratch::new();
    let path = scratch.path().join("utf16.txt");
    let original = utf16le_with_bom("one\r\ntwo\r\n");
    fs::write(&path, &original).expect("write fixture");

    let loaded = filesystem::load(&path).expect("load fixture");
    assert_eq!(loaded.encoding, Encoding::Utf16Le);
    assert!(loaded.bom);
    assert_eq!(loaded.eol, Eol::CrLf);

    filesystem::save(&path, &loaded.text, loaded.eol, loaded.encoding, loaded.bom)
        .expect("save fixture");

    assert_eq!(
        fs::read(&path).expect("read saved file"),
        original,
        "UTF-16 LE BOM and CRLF must survive an unmodified save"
    );
}

#[test]
fn atomic_save_preserves_utf16be_bom_and_crlf() {
    // The sibling LE test existed from the start; BE was only covered through
    // the recovery round trip, which is not the same code path as a save.
    let scratch = Scratch::new();
    let path = scratch.path().join("utf16be.txt");
    let text = "one\r\ntwo\r\n";
    let mut original = vec![0xFE, 0xFF];
    for unit in text.encode_utf16() {
        original.extend_from_slice(&unit.to_be_bytes());
    }
    fs::write(&path, &original).expect("write fixture");

    let loaded = filesystem::load(&path).expect("load fixture");
    assert_eq!(loaded.encoding, Encoding::Utf16Be);
    assert!(loaded.bom, "the big-endian BOM is detected");
    assert_eq!(loaded.eol, Eol::CrLf);
    // The buffer is always LF internally; the CRLF lives in `eol` and is
    // applied again on save.
    assert_eq!(loaded.text, "one\ntwo\n");

    filesystem::save(&path, &loaded.text, loaded.eol, loaded.encoding, loaded.bom)
        .expect("save fixture");

    assert_eq!(
        fs::read(&path).expect("read saved file"),
        original,
        "UTF-16 BE BOM and CRLF must survive an unmodified save"
    );
}

#[test]
fn atomic_save_normalises_mixed_line_endings_to_the_dominant_one() {
    let scratch = Scratch::new();
    let path = scratch.file("mixed.txt", "one\r\ntwo\nthree\r\nfour\n");
    let loaded = filesystem::load(&path).expect("load mixed EOL fixture");
    assert!(loaded.mixed_eol, "the fixture mixes CRLF and LF");
    assert_eq!(loaded.eol, Eol::CrLf, "CRLF wins this tie");

    filesystem::save(&path, &loaded.text, loaded.eol, loaded.encoding, loaded.bom)
        .expect("save mixed EOL fixture");

    assert_eq!(
        fs::read(&path).expect("read saved file"),
        b"one\r\ntwo\r\nthree\r\nfour\r\n",
        "a mixed file is written with the dominant convention"
    );
}

#[test]
fn atomic_save_preserves_existing_permissions() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new();
        use std::os::unix::fs::MetadataExt;
        let path = scratch.file("secret.txt", "secret\n");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod fixture");
        let before = fs::metadata(&path).expect("before metadata");

        filesystem::save(&path, "still secret\n", Eol::Lf, Encoding::Utf8, false)
            .expect("save fixture");

        let after = fs::metadata(&path).expect("stat saved file");
        let mode = after.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the saved file keeps its private mode");
        assert_eq!(after.uid(), before.uid(), "owner is preserved");
        assert_eq!(after.gid(), before.gid(), "group is preserved");
    }
}

fn temp_files(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .expect("read scratch dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.contains("vibe-tmp"))
        .collect()
}

#[test]
fn atomic_save_refuses_a_hard_linked_target_without_touching_any_link() {
    #[cfg(unix)]
    {
        let scratch = Scratch::new();
        let primary = scratch.file("primary.txt", "old\n");
        let sibling = scratch.path().join("sibling.txt");
        fs::hard_link(&primary, &sibling).expect("create hard link");

        let err = filesystem::save(&primary, "new\n", Eol::Lf, Encoding::Utf8, false)
            .expect_err("a hard-linked target must be refused");

        let message = err.user_message();
        assert!(message.contains("hard link"), "{message}");
        assert!(message.contains("2 hard links"), "{message}");
        assert_eq!(
            fs::read_to_string(&primary).expect("read primary"),
            "old\n",
            "the primary link keeps its bytes"
        );
        assert_eq!(
            fs::read_to_string(&sibling).expect("read sibling"),
            "old\n",
            "the sibling link keeps its bytes"
        );
        assert!(
            temp_files(scratch.path()).is_empty(),
            "the refusal happens before temp creation"
        );
    }
}

#[test]
fn atomic_save_follows_a_dangling_symlink_and_preserves_the_link() {
    #[cfg(unix)]
    {
        let scratch = Scratch::new();
        let target = scratch.path().join("not-created-yet.txt");
        let link = scratch.path().join("link.txt");
        std::os::unix::fs::symlink("not-created-yet.txt", &link).expect("create symlink");

        filesystem::save(&link, "new\n", Eol::Lf, Encoding::Utf8, false)
            .expect("save through dangling symlink");

        let meta = fs::symlink_metadata(&link).expect("stat link");
        assert!(
            meta.file_type().is_symlink(),
            "saving through a symlink must keep the link, even when its target is new"
        );
        assert_eq!(
            fs::read_to_string(&target).expect("read symlink target"),
            "new\n",
            "the content belongs in the link target"
        );
    }
}

#[test]
fn atomic_save_follows_a_relative_dangling_symlink() {
    #[cfg(unix)]
    {
        let scratch = Scratch::new();
        let subdir = scratch.path().join("sub");
        fs::create_dir(&subdir).expect("create subdir");
        let target = scratch.path().join("outside.txt");
        let link = subdir.join("link.txt");
        std::os::unix::fs::symlink("../outside.txt", &link).expect("create symlink");

        filesystem::save(&link, "new\n", Eol::Lf, Encoding::Utf8, false)
            .expect("save through relative dangling symlink");

        assert!(
            fs::symlink_metadata(&link)
                .expect("stat link")
                .file_type()
                .is_symlink(),
            "the relative link survives"
        );
        assert_eq!(
            fs::read_to_string(&target).expect("read target"),
            "new\n",
            "the relative target is created"
        );
    }
}

#[test]
fn atomic_save_keeps_a_valid_symlink_and_updates_its_target() {
    #[cfg(unix)]
    {
        let scratch = Scratch::new();
        let target = scratch.file("target.txt", "old\n");
        let link = scratch.path().join("link.txt");
        std::os::unix::fs::symlink("target.txt", &link).expect("create symlink");

        filesystem::save(&link, "new\n", Eol::Lf, Encoding::Utf8, false).expect("save via link");

        assert!(fs::symlink_metadata(&link)
            .expect("stat link")
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_to_string(&target).expect("read target"), "new\n");
    }
}

#[test]
fn atomic_save_refuses_a_symlink_cycle_without_replacing_anything() {
    #[cfg(unix)]
    {
        let scratch = Scratch::new();
        let first = scratch.path().join("first.txt");
        let second = scratch.path().join("second.txt");
        std::os::unix::fs::symlink("second.txt", &first).expect("first link");
        std::os::unix::fs::symlink("first.txt", &second).expect("second link");

        let err = filesystem::save(&first, "new\n", Eol::Lf, Encoding::Utf8, false)
            .expect_err("a cycle cannot be resolved");

        assert!(
            err.user_message().contains("symbolic links"),
            "the error is actionable: {}",
            err.user_message()
        );
        assert!(fs::symlink_metadata(&first)
            .expect("stat first")
            .file_type()
            .is_symlink());
        assert!(fs::symlink_metadata(&second)
            .expect("stat second")
            .file_type()
            .is_symlink());
        assert!(temp_files(scratch.path()).is_empty());
    }
}

#[test]
fn atomic_save_handles_a_near_name_max_target() {
    #[cfg(unix)]
    {
        let scratch = Scratch::new();
        let name = format!("{}.txt", "n".repeat(250));
        assert_eq!(name.len(), 254, "near NAME_MAX but legal");
        let path = scratch.path().join(&name);
        fs::write(&path, "old\n").expect("write near-max fixture");

        filesystem::save(&path, "new\n", Eol::Lf, Encoding::Utf8, false)
            .expect("a legal long filename remains savable");

        assert_eq!(fs::read_to_string(&path).expect("read target"), "new\n");
        assert!(
            temp_files(scratch.path()).is_empty(),
            "bounded temp naming leaves no artifact"
        );
    }
}

#[test]
fn atomic_save_follows_an_absolute_dangling_symlink_across_directories() {
    #[cfg(unix)]
    {
        let scratch = Scratch::new();
        let link_dir = scratch.path().join("links");
        let target_dir = scratch.path().join("targets");
        fs::create_dir(&link_dir).expect("create link dir");
        fs::create_dir(&target_dir).expect("create target dir");
        let target = target_dir.join("created-by-save.txt");
        let link = link_dir.join("link.txt");
        std::os::unix::fs::symlink(&target, &link).expect("create absolute symlink");
        assert!(target.is_absolute());

        filesystem::save(&link, "new\n", Eol::Lf, Encoding::Utf8, false)
            .expect("save through absolute dangling symlink");

        assert!(
            fs::symlink_metadata(&link)
                .expect("stat link")
                .file_type()
                .is_symlink(),
            "the link itself survives"
        );
        assert_eq!(
            fs::read_to_string(&target).expect("read resolved target"),
            "new\n"
        );
        assert!(
            temp_files(&link_dir).is_empty(),
            "no temp artifact beside the link"
        );
        assert!(
            temp_files(&target_dir).is_empty(),
            "no temp artifact beside the resolved target"
        );
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn atomic_save_preserves_user_xattrs() {
    use rustix::fs::{getxattr, setxattr, XattrFlags};

    let scratch = Scratch::new();
    let path = scratch.file("tagged.txt", "old\n");
    let name = if cfg!(target_os = "macos") {
        "com.vibe.test"
    } else {
        "user.vibe.test"
    };
    let expected = vec![b'x'; 5000];
    if let Err(error) = setxattr(&path, name, &expected, XattrFlags::empty()) {
        // Some filesystems cannot store user xattrs at all: tmpfs refuses with
        // ENOSPC, overlayfs with EOPNOTSUPP. That is a property of where the
        // test happens to run, not of the save, so the case is skipped and said
        // out loud rather than reported as a failure of the editor.
        match error {
            rustix::io::Errno::NOSPC | rustix::io::Errno::NOTSUP | rustix::io::Errno::PERM => {
                eprintln!("skipping: this filesystem cannot store {name} ({error})");
                return;
            }
            other => panic!("set fixture xattr: {other}"),
        }
    }

    filesystem::save(&path, "new\n", Eol::Lf, Encoding::Utf8, false).expect("save fixture");

    let mut value = vec![0u8; 8192];
    let len = getxattr(&path, name, &mut value).expect("read xattr after save");
    assert_eq!(&value[..len], expected, "the target xattr is preserved");
}

#[cfg(target_os = "linux")]
#[test]
fn atomic_save_round_trips_a_target_with_no_xattrs() {
    use rustix::buffer::spare_capacity;
    use rustix::fs::listxattr;

    let scratch = Scratch::new();
    let path = scratch.file("plain.txt", "old\n");
    let mut before = Vec::<u8>::with_capacity(1024);
    let before_len = listxattr(&path, spare_capacity(&mut before)).expect("list before");
    assert_eq!(before_len, 0, "fixture starts with no xattrs");

    filesystem::save(&path, "new\n", Eol::Lf, Encoding::Utf8, false).expect("save fixture");

    let mut after = Vec::<u8>::with_capacity(1024);
    let after_len = listxattr(&path, spare_capacity(&mut after)).expect("list after");
    assert_eq!(after_len, 0, "no xattrs are introduced by the save");
}

#[cfg(target_os = "macos")]
#[test]
fn atomic_save_does_not_add_new_user_xattrs_on_macos() {
    use rustix::buffer::spare_capacity;
    use rustix::fs::{getxattr, listxattr, setxattr, XattrFlags};

    fn names(path: &Path) -> Vec<Vec<u8>> {
        let mut buf = Vec::<u8>::with_capacity(1024);
        let len = listxattr(path, spare_capacity(&mut buf)).expect("list xattrs");
        buf.truncate(len);
        buf.split(|b| *b == 0)
            .filter(|name| !name.is_empty())
            .map(|name| name.to_vec())
            .collect()
    }

    let scratch = Scratch::new();
    let path = scratch.file("plain.txt", "old\n");
    let name = "user.vibe.preserve";
    setxattr(&path, name, b"keep", XattrFlags::empty()).expect("set fixture user xattr");
    let before = names(&path);

    filesystem::save(&path, "new\n", Eol::Lf, Encoding::Utf8, false).expect("save fixture");

    let mut value = [0u8; 16];
    let len = getxattr(&path, name, &mut value).expect("preexisting user xattr survives");
    assert_eq!(&value[..len], b"keep");

    let after = names(&path);
    let added_user: Vec<String> = after
        .iter()
        .filter(|name| name.starts_with(b"user.") && !before.contains(name))
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect();
    assert!(
        added_user.is_empty(),
        "saving must not add user.* xattrs: {added_user:?}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn atomic_save_preserves_macos_acl() {
    use std::process::Command;

    let scratch = Scratch::new();
    let path = scratch.file("acl.txt", "old\n");
    let status = Command::new("chmod")
        .args(["+a", "everyone allow read"])
        .arg(&path)
        .status()
        .expect("run chmod +a");
    assert!(status.success(), "fixture ACL was applied");

    filesystem::save(&path, "new\n", Eol::Lf, Encoding::Utf8, false).expect("save fixture");

    let output = Command::new("ls")
        .arg("-le")
        .arg(&path)
        .output()
        .expect("run ls -le");
    let listing = String::from_utf8_lossy(&output.stdout);
    assert!(
        listing.contains("everyone allow read"),
        "ACL survives save: {listing}"
    );
}
