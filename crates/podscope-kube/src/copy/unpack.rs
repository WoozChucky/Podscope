//! Writes an archive from a container to a folder of this PC.
//!
//! The container may be in somebody else's hands, so nothing in the archive is
//! trusted. Only files and folders are written, each of them new, and below the
//! one path that was asked for. Everything else is left out and counted.

use std::cell::Cell;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::{bail, ensure, Context, Result};
use tar::{Archive, EntryType};

use super::{LeftOut, Progress};

/// The most that comes between two entries: their headers, long names and what
/// fills up blocks. `tar` keeps the names in memory.
const BETWEEN_ENTRIES: u64 = 1024 * 1024;

/// The longest path of an entry, in bytes.
const LONGEST_PATH: usize = 4096;

/// The longest name of a file on Windows, in UTF-16 units.
const LONGEST_NAME: usize = 255;

const NOT_WHOLE: &str = "The archive from the container is not whole.";

/// Whether Windows can have a file of this name that is just that file.
pub fn is_allowed_name(name: &str) -> bool {
    let is_forbidden = |c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c);
    // Windows drops these, so that it would be another file.
    let ends_badly = name.is_empty() || name.ends_with(['.', ' ']);
    if ends_badly || name.contains(is_forbidden) || name.encode_utf16().count() > LONGEST_NAME {
        return false;
    }
    // With any ending, these are devices.
    let stem = name.split('.').next().unwrap_or(name);
    let stem = stem.trim_end().to_uppercase();
    let is_numbered = ["COM", "LPT"].iter().any(|device| {
        let number = stem.strip_prefix(device).unwrap_or_default();
        let mut chars = number.chars();
        matches!((chars.next(), chars.next()), (Some(n), None) if "0123456789¹²³".contains(n))
    });
    let devices = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
    !is_numbered && !devices.contains(&stem.as_str())
}

/// Counts what is read, and stops at the end or when `room` is used up.
struct Watched<R> {
    from: R,
    room: Rc<Cell<Option<u64>>>,
    is_over: Rc<Cell<bool>>,
}

impl<R: Read> Read for Watched<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.from.read(buffer)?;
        if read == 0 && !buffer.is_empty() {
            self.is_over.set(true);
        }
        if let Some(room) = self.room.get() {
            let Some(left) = room.checked_sub(read as u64) else {
                return Err(io::Error::other("The archive has a name that is too long."));
            };
            self.room.set(Some(left));
        }
        Ok(read)
    }
}

/// The parts of the path of an entry below the wanted one, or nothing if it may
/// not be written.
fn parts_below(path: &[u8], wanted: Option<&str>) -> Option<Vec<String>> {
    let path = std::str::from_utf8(path).ok()?;
    if path.len() > LONGEST_PATH || path.starts_with('/') {
        return None;
    }
    let mut parts = path.split('/').filter(|part| !matches!(*part, "" | "."));
    if let Some(wanted) = wanted {
        if parts.next() != Some(wanted) {
            return None;
        }
    }
    let parts: Vec<String> = parts.map(String::from).collect();
    // This also refuses "..", which ends in a dot.
    parts
        .iter()
        .all(|part| is_allowed_name(part))
        .then_some(parts)
}

/// Writes entries below a path that does not exist yet.
struct Writer<'a> {
    to: &'a Path,
    /// The folders that were made, by their parts. A folder that exists without
    /// being in here has a name that only differs in upper and lower case.
    folders: HashSet<Vec<String>>,
    progress: &'a Progress,
}

impl Writer<'_> {
    fn path(&self, parts: &[String]) -> PathBuf {
        let mut path = self.to.to_path_buf();
        path.extend(parts);
        path
    }

    /// Makes a folder and those above it. Returns whether it is there and is
    /// the one that was meant.
    fn folder(&mut self, parts: &[String]) -> Result<bool> {
        for count in 0..=parts.len() {
            let parts = &parts[..count];
            if self.folders.contains(parts) {
                continue;
            }
            let path = self.path(parts);
            if let Err(e) = fs::create_dir(&path) {
                return is_taken(&path, e);
            }
            self.folders.insert(parts.to_vec());
        }
        Ok(true)
    }

    /// Makes a new file, unless there is something of this name already.
    fn file(&mut self, parts: &[String]) -> Result<Option<File>> {
        if let Some((_, folder)) = parts.split_last() {
            if !self.folder(folder)? {
                return Ok(None);
            }
        }
        let path = self.path(parts);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => Ok(Some(file)),
            Err(e) => is_taken(&path, e).map(|_| None),
        }
    }
}

/// Something could not be made. That is fine if there is something else of that
/// name, which stays.
fn is_taken(path: &Path, e: io::Error) -> Result<bool> {
    if fs::symlink_metadata(path).is_ok() {
        return Ok(false);
    }
    Err(e).with_context(|| format!("Could not write {}", path.display()))
}

/// Writes the archive to `to`, which must not exist yet. `name` is what was asked
/// for: only that and what is below it is written. Without it, everything is.
///
/// An error means that the archive is not whole, or could not be written. What
/// was written until then is the caller's to remove.
pub fn unpack(
    archive: impl Read,
    name: Option<&str>,
    to: &Path,
    progress: &Progress,
) -> Result<LeftOut> {
    let room = Rc::new(Cell::new(None));
    let is_over = Rc::new(Cell::new(false));
    let mut archive = Archive::new(Watched {
        from: archive,
        room: room.clone(),
        is_over: is_over.clone(),
    });
    let mut left_out = LeftOut::default();
    let mut writer = Writer {
        to,
        folders: HashSet::new(),
        progress,
    };
    let mut buffer = vec![0; 128 * 1024];
    let mut entries = archive.entries()?;
    loop {
        room.set(Some(BETWEEN_ENTRIES));
        let Some(entry) = entries.next() else {
            break;
        };
        let mut entry = entry.context(NOT_WHOLE)?;
        room.set(None);

        let kind = entry.header().entry_type();
        let parts = parts_below(&entry.path_bytes(), name);
        let mut file = None;
        match (kind, parts) {
            // About the archive, not a file.
            (EntryType::XGlobalHeader, _) => {}
            // `tar` would write out holes in it, however large they claim to be.
            (EntryType::GNUSparse, _) => bail!("The archive has a file with holes."),
            (EntryType::Directory, Some(parts)) => {
                if !writer.folder(&parts)? {
                    left_out.repeated += 1;
                }
            }
            (EntryType::Regular | EntryType::Continuous, Some(parts)) => {
                file = writer.file(&parts)?;
                if file.is_none() {
                    left_out.repeated += 1;
                }
            }
            (EntryType::Symlink | EntryType::Link, Some(parts)) if parts.is_empty() => {
                let target = entry.link_name_bytes().unwrap_or_default();
                let target = super::printable(&String::from_utf8_lossy(&target));
                bail!("This is a link to {target}. Copy that instead.");
            }
            (EntryType::Symlink | EntryType::Link, _) => left_out.links += 1,
            (EntryType::Regular | EntryType::Continuous | EntryType::Directory, None) => {
                left_out.names += 1;
            }
            (_, Some(parts)) if parts.is_empty() => {
                bail!("This is neither a file nor a folder.");
            }
            _ => left_out.special += 1,
        }

        let size = entry.size();
        let mut done = 0;
        loop {
            let read = entry.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            done += read as u64;
            if let Some(file) = &mut file {
                file.write_all(&buffer[..read])
                    .context("Could not write the file")?;
                writer.progress.add_bytes(read as u64);
            }
        }
        ensure!(done == size, NOT_WHOLE);
        if file.is_some() {
            writer.progress.add_file();
        }
    }

    // `tar` takes the end of the data for the end of the archive. A whole one ends
    // with two empty blocks, of which it has read the first.
    ensure!(!is_over.get(), NOT_WHOLE);
    let mut rest = archive.into_inner();
    let mut block = [0; 512];
    let is_read = rest.read_exact(&mut block).is_ok();
    ensure!(is_read && block == [0; 512], NOT_WHOLE);
    // Whoever writes the archive may fill it up, and waits until that is read.
    room.set(Some(BETWEEN_ENTRIES));
    io::copy(&mut rest, &mut io::sink())?;

    if name.is_none() {
        writer.folder(&[])?;
    }
    ensure!(
        fs::symlink_metadata(to).is_ok(),
        "The container did not send what was asked for."
    );
    Ok(left_out)
}

#[cfg(test)]
mod tests {
    use tar::{Builder, Header};

    use super::*;
    use crate::copy::tests::{folder, Folder};

    /// Makes archives that no honest `tar` would.
    struct Maker(Vec<u8>);

    impl Maker {
        fn new() -> Self {
            Self(Vec::new())
        }

        fn header(kind: EntryType, name: &[u8], size: usize) -> Header {
            let mut header = Header::new_gnu();
            header.as_old_mut().name[..name.len()].copy_from_slice(name);
            header.set_entry_type(kind);
            header.set_mode(0o644);
            header.set_size(size as u64);
            header.set_cksum();
            header
        }

        fn entry(mut self, kind: EntryType, name: impl AsRef<[u8]>, data: &[u8]) -> Self {
            let header = Self::header(kind, name.as_ref(), data.len());
            self.0.extend(header.as_bytes());
            self.0.extend(data);
            self.0.resize(self.0.len().next_multiple_of(512), 0);
            self
        }

        fn file(self, name: impl AsRef<[u8]>, data: &str) -> Self {
            self.entry(EntryType::Regular, name, data.as_bytes())
        }

        fn folder(self, name: &str) -> Self {
            self.entry(EntryType::Directory, name, b"")
        }

        fn link(mut self, kind: EntryType, name: &str, target: &str) -> Self {
            let mut header = Self::header(kind, name.as_bytes(), 0);
            header.set_link_name(target).unwrap();
            header.set_cksum();
            self.0.extend(header.as_bytes());
            self
        }

        fn end(mut self) -> Vec<u8> {
            self.0.resize(self.0.len() + 1024, 0);
            self.0
        }
    }

    /// Unpacks what is below "app" to "new" in a folder of its own.
    fn unpacked(archive: &[u8]) -> (Folder, Result<LeftOut>, Progress) {
        let folder = folder();
        let progress = Progress::default();
        let result = unpack(archive, Some("app"), &folder.path().join("new"), &progress);
        (folder, result, progress)
    }

    /// Everything in the folder with "/" between names, and the text of files.
    fn found(folder: &Folder) -> Vec<String> {
        fn walk(path: &Path, name: String, all: &mut Vec<String>) {
            if path.is_file() {
                let text = fs::read_to_string(path).unwrap();
                return all.push(format!("{name}={text}"));
            }
            all.push(format!("{name}/"));
            let mut inside: Vec<_> = fs::read_dir(path).unwrap().map(Result::unwrap).collect();
            inside.sort_by_key(fs::DirEntry::file_name);
            for entry in inside {
                let inner = entry.file_name().into_string().unwrap();
                walk(&entry.path(), format!("{name}/{inner}"), all);
            }
        }
        let mut all = Vec::new();
        for entry in fs::read_dir(folder.path()).unwrap() {
            let entry = entry.unwrap();
            walk(
                &entry.path(),
                entry.file_name().into_string().unwrap(),
                &mut all,
            );
        }
        all
    }

    #[test]
    fn files_and_folders_are_written() {
        let archive = Maker::new()
            .folder("./app/")
            .file("./app/a b.txt", "one")
            .folder("./app/empty/")
            // The folder above it did not come.
            .file("./app/deep/er/ü", "two")
            .file("./app/-dash", "")
            .end();
        let (folder, result, progress) = unpacked(&archive);
        assert_eq!(result.unwrap(), LeftOut::default());
        let expected = [
            "new/",
            "new/-dash=",
            "new/a b.txt=one",
            "new/deep/",
            "new/deep/er/",
            "new/deep/er/ü=two",
            "new/empty/",
        ];
        assert_eq!(found(&folder), expected);
        assert_eq!((progress.files(), progress.bytes()), (3, 6));
    }

    #[test]
    fn a_single_file_is_written() {
        let (folder, result, _) = unpacked(&Maker::new().file("./app", "text").end());
        assert_eq!(result.unwrap(), LeftOut::default());
        assert_eq!(found(&folder), ["new=text"]);
    }

    #[test]
    fn the_root_has_no_name() {
        let archive = Maker::new().folder("./").file("./etc/hosts", "h").end();
        let folder = folder();
        let to = folder.path().join("new");
        unpack(&archive[..], None, &to, &Progress::default()).unwrap();
        assert_eq!(found(&folder), ["new/", "new/etc/", "new/etc/hosts=h"]);
    }

    #[test]
    fn nothing_is_written_outside() {
        let archive = Maker::new()
            .folder("./app/")
            .file("/app/absolute", "x")
            .file("./app/../up", "x")
            .file("../app/up", "x")
            .file("./other/file", "x")
            .file("./app/..\\back", "x")
            .file("./app/C:\\drive", "x")
            .file("./app/C:drive", "x")
            .file("./app/ok", "x")
            .end();
        let (folder, result, _) = unpacked(&archive);
        assert_eq!(result.unwrap().names, 7);
        assert_eq!(found(&folder), ["new/", "new/ok=x"]);
    }

    #[test]
    fn links_and_devices_are_left_out() {
        let archive = Maker::new()
            .folder("./app/")
            .link(EntryType::Symlink, "./app/out", "/etc")
            .link(EntryType::Link, "./app/hard", "./app/ok")
            // Through the link, if it had been made.
            .file("./app/out/passwd", "x")
            .entry(EntryType::Fifo, "./app/pipe", b"")
            .entry(EntryType::Char, "./app/null", b"")
            .entry(EntryType::Block, "./app/disk", b"")
            .entry(EntryType::new(b'Z'), "./app/what", b"data")
            .end();
        let (folder, result, _) = unpacked(&archive);
        let left_out = result.unwrap();
        assert_eq!((left_out.links, left_out.special), (2, 4));
        assert_eq!(found(&folder), ["new/", "new/out/", "new/out/passwd=x"]);
    }

    #[test]
    fn a_link_says_where_it_leads() {
        let link = |kind| Maker::new().link(kind, "./app", "/data\u{7}/app").end();
        let (folder, result, _) = unpacked(&link(EntryType::Symlink));
        let text = result.unwrap_err().to_string();
        assert!(text.contains("link to /data/app."), "{text}");
        assert!(found(&folder).is_empty());
        let pipe = Maker::new().entry(EntryType::Fifo, "./app", b"").end();
        assert!(unpacked(&pipe).1.is_err());
    }

    #[test]
    fn names_that_windows_does_not_allow_are_left_out() {
        for name in [
            "CON", "con", "NUL.txt", "nul .txt", "Com1", "LPT9.log", "COM¹", "CONIN$", "a.", "a ",
            "a:b", "a?", "a*", "a|b", "a\"b", "<a>", "a\\b", "a\tb", "a\u{1}", "..", "...",
        ] {
            assert!(!is_allowed_name(name), "{name:?}");
            let entry = format!("./app/{name}");
            let below = format!("./app/{name}/x");
            let archive = Maker::new()
                .folder("./app/")
                .file(entry, "x")
                .file(below, "x")
                .end();
            let (folder, result, _) = unpacked(&archive);
            assert_eq!(result.unwrap().names, 2, "{name:?}");
            assert_eq!(found(&folder), ["new/"], "{name:?}");
        }
        assert!(!is_allowed_name(&"a".repeat(256)));
        for name in [
            "a", "-a", ".a", " a", "a b", "console", "COM", "COM10", "nul-1", "ü", "a..b",
        ] {
            assert!(is_allowed_name(name), "{name:?}");
        }
        // Not text at all.
        let archive = Maker::new().file(b"./app/\xff\xfe", "x").end();
        let folder = folder();
        let to = folder.path().join("new");
        assert!(unpack(&archive[..], Some("app"), &to, &Progress::default()).is_err());
    }

    #[test]
    fn a_name_that_comes_again_does_not_replace_the_first() {
        let archive = Maker::new()
            .folder("./app/")
            .file("./app/a", "first")
            .file("./app/a", "second")
            .file("./app/a/below", "x")
            .folder("./app/sub/")
            .folder("./app/sub/")
            .file("./app/sub", "x")
            .end();
        let (folder, result, progress) = unpacked(&archive);
        assert_eq!(result.unwrap().repeated, 3);
        assert_eq!(found(&folder), ["new/", "new/a=first", "new/sub/"]);
        assert_eq!(progress.files(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn names_that_differ_only_in_case_are_the_same_on_windows() {
        let archive = Maker::new()
            .folder("./app/")
            .file("./app/Readme", "first")
            .file("./app/README", "second")
            .folder("./app/sub/")
            .file("./app/sub/a", "first")
            .folder("./app/SUB/")
            .file("./app/SUB/b", "second")
            .end();
        let (folder, result, _) = unpacked(&archive);
        assert_eq!(result.unwrap().repeated, 3);
        let expected = ["new/", "new/Readme=first", "new/sub/", "new/sub/a=first"];
        assert_eq!(found(&folder), expected);
    }

    #[test]
    fn an_archive_has_to_be_whole() {
        let whole = Maker::new()
            .folder("./app/")
            .file("./app/a", &"x".repeat(700))
            .file("./app/b", "y")
            .end();
        assert!(unpacked(&whole).1.is_ok());
        // `tar` fills up the last record.
        let filled = [whole.clone(), vec![0; 9000]].concat();
        assert!(unpacked(&filled).1.is_ok());
        // Wherever it ends, also between two files, and with one empty block.
        for length in (0..whole.len()).step_by(256) {
            assert!(unpacked(&whole[..length]).1.is_err(), "{length}");
        }
        let mut damaged = whole.clone();
        damaged[600] ^= 1;
        assert!(unpacked(&damaged).1.is_err());
    }

    #[test]
    fn long_names_arrive_but_not_endless_ones() {
        let long = "n".repeat(200);
        let mut builder = Builder::new(Vec::new());
        let mut header = Header::new_gnu();
        header.set_size(1);
        let path = format!("app/{long}/{long}");
        builder.append_data(&mut header, path, &b"x"[..]).unwrap();
        let (folder, result, _) = unpacked(&builder.into_inner().unwrap());
        assert_eq!(result.unwrap(), LeftOut::default());
        assert_eq!(found(&folder)[2], format!("new/{long}/{long}=x"));

        let endless = vec![b'n'; 3 * BETWEEN_ENTRIES as usize];
        let archive = Maker::new()
            .entry(EntryType::GNULongName, "././@LongLink", &endless)
            .file("./app", "x")
            .end();
        assert!(unpacked(&archive).1.is_err());
    }

    #[test]
    fn a_file_with_holes_is_refused() {
        let archive = Maker::new().entry(EntryType::GNUSparse, "./app", b"").end();
        assert!(unpacked(&archive).1.is_err());
    }
}
