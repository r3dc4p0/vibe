//! P0 regressions for the atomic-save primitive.
//!
//! `filesystem::save` writes a sibling temp file and renames it over the
//! target. That protects against truncation, but the details around the rename
//! are observable:
//!
//! * the temp file is created with ordinary umask-derived permissions and only
//!   `chmod`ed to the target's mode after the bytes are written and synced, so
//!   a private file is briefly world/group readable;
//! * a target with multiple hard links loses the other names: the rename
//!   detaches them and they keep the old content;
//! * a dangling symlink is not followed (canonicalize fails), so the rename
//!   replaces the link itself with a regular file.
//!
//! The first is a race and is recorded in `docs/validation.md` as an
//! inspection finding; the other two are deterministic and pinned here. The
//! encoding/EOL and permission cases are passing locks: they describe behaviour
//! the current implementation already gets right.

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
        let path = scratch.file("secret.txt", "secret\n");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod fixture");

        filesystem::save(&path, "still secret\n", Eol::Lf, Encoding::Utf8, false)
            .expect("save fixture");

        let mode = fs::metadata(&path)
            .expect("stat saved file")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the saved file keeps its private mode");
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
fn a_failed_atomic_save_leaves_no_temp_file_behind() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new();
        let dir = scratch.path().join("locked");
        fs::create_dir_all(&dir).expect("create locked dir");
        let path = dir.join("notes.txt");
        fs::write(&path, "old\n").expect("write fixture");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).expect("lock dir");

        let result = filesystem::save(&path, "new\n", Eol::Lf, Encoding::Utf8, false);

        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("unlock dir");
        assert!(result.is_err(), "the save cannot create its temp file");
        assert!(
            temp_files(&dir).is_empty(),
            "a failed save must not leave .vibe-tmp files: {:?}",
            temp_files(&dir)
        );
        assert_eq!(
            fs::read_to_string(&path).expect("read original"),
            "old\n",
            "the original is untouched"
        );
    }
}

#[test]
fn atomic_save_updates_every_hard_link_to_the_file() {
    #[cfg(unix)]
    {
        let scratch = Scratch::new();
        let primary = scratch.file("primary.txt", "old\n");
        let sibling = scratch.path().join("sibling.txt");
        fs::hard_link(&primary, &sibling).expect("create hard link");

        filesystem::save(&primary, "new\n", Eol::Lf, Encoding::Utf8, false)
            .expect("save through one link");

        assert_eq!(fs::read_to_string(&primary).expect("read primary"), "new\n");
        assert_eq!(
            fs::read_to_string(&sibling).expect("read sibling"),
            "new\n",
            "a rename over one name must not leave another hard link with stale content"
        );
    }
}

#[test]
fn atomic_save_follows_a_dangling_symlink_instead_of_replacing_it() {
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
