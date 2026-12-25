//! Makes an archive of a file or a folder of this PC, for a container.

use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{ensure, Context, Result};
use tar::{Builder, EntryType, Header};

use super::{LeftOut, Progress};

/// Counts what goes into the archive.
struct Counted<'a> {
    from: io::Take<File>,
    progress: &'a Progress,
}

impl Read for Counted<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.from.read(buffer)?;
        self.progress.add_bytes(read as u64);
        Ok(read)
    }
}

/// Windows has no permissions like these, so everybody can read what arrives.
fn header(kind: EntryType, size: u64, about: &Metadata) -> Header {
    let mut header = Header::new_gnu();
    header.set_entry_type(kind);
    header.set_size(size);
    header.set_mode(if kind.is_dir() { 0o755 } else { 0o644 });
    let changed = about.modified().ok();
    let changed = changed.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
    header.set_mtime(changed.map_or(0, |at| at.as_secs()));
    header
}

/// Writes `source` and what is in it to `archive`, under its own name. Links are
/// left out: they can lead anywhere.
pub fn pack(
    source: &Path,
    name: &str,
    archive: impl Write,
    progress: &Progress,
) -> Result<LeftOut> {
    let mut builder = Builder::new(archive);
    let mut left_out = LeftOut::default();
    let mut open: Vec<(PathBuf, String)> = vec![(source.to_path_buf(), name.to_string())];
    while let Some((path, name)) = open.pop() {
        let unread = || format!("Could not read {}", path.display());
        let about = fs::symlink_metadata(&path).with_context(unread)?;
        // The user chose the first one, wherever it leads.
        let is_first = path == source;
        let about = match about.is_symlink() && is_first {
            true => fs::metadata(&path).with_context(unread)?,
            false => about,
        };
        if about.is_dir() {
            let mut header = header(EntryType::Directory, 0, &about);
            builder.append_data(&mut header, &name, io::empty())?;
            for inside in fs::read_dir(&path).with_context(unread)? {
                let inside = inside.with_context(unread)?;
                match inside.file_name().to_str() {
                    Some(inner) => open.push((inside.path(), format!("{name}/{inner}"))),
                    None => left_out.names += 1,
                }
            }
        } else if about.is_file() {
            let file = File::open(&path).with_context(unread)?;
            // The size goes before the data, whatever becomes of the file.
            let size = file.metadata().with_context(unread)?.len();
            let mut data = Counted {
                from: file.take(size),
                progress,
            };
            let mut header = header(EntryType::Regular, size, &about);
            builder.append_data(&mut header, &name, &mut data)?;
            let is_whole = data.from.limit() == 0;
            ensure!(is_whole, "{} became shorter meanwhile.", path.display());
            progress.add_file();
        } else if about.is_symlink() {
            left_out.links += 1;
        } else {
            left_out.special += 1;
        }
    }
    builder.into_inner()?.flush()?;
    Ok(left_out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::copy::tests::folder;
    use crate::copy::unpack::unpack;

    #[test]
    fn what_is_packed_arrives_as_it_was() {
        let here = folder();
        let source = here.path().join("app");
        fs::create_dir_all(source.join("sub/empty")).unwrap();
        fs::write(source.join("-a b ü.txt"), "one").unwrap();
        fs::write(source.join("sub").join("n".repeat(150)), "two").unwrap();
        let (progress, mut archive) = (Progress::default(), Vec::new());
        let left_out = pack(&source, "app", &mut archive, &progress).unwrap();
        assert_eq!(left_out, LeftOut::default());
        assert_eq!((progress.files(), progress.bytes()), (2, 6));

        let to = here.path().join("new");
        unpack(&archive[..], Some("app"), &to, &Progress::default()).unwrap();
        assert_eq!(fs::read_to_string(to.join("-a b ü.txt")).unwrap(), "one");
        let long = to.join("sub").join("n".repeat(150));
        assert_eq!(fs::read_to_string(long).unwrap(), "two");
        assert!(to.join("sub/empty").is_dir());

        let mut archive = Vec::new();
        let file = source.join("-a b ü.txt");
        pack(&file, "-a b ü.txt", &mut archive, &progress).unwrap();
        let to = here.path().join("file");
        unpack(&archive[..], Some("-a b ü.txt"), &to, &Progress::default()).unwrap();
        assert_eq!(fs::read_to_string(to).unwrap(), "one");
    }

    #[test]
    fn links_inside_are_left_out() {
        let here = folder();
        let source = here.path().join("app");
        fs::create_dir_all(here.path().join("secret")).unwrap();
        fs::write(here.path().join("secret/key"), "x").unwrap();
        fs::create_dir_all(&source).unwrap();
        crate::copy::tests::link(&here.path().join("secret"), &source.join("to-secret"));
        let (progress, mut archive) = (Progress::default(), Vec::new());
        let left_out = pack(&source, "app", &mut archive, &progress).unwrap();
        assert_eq!((left_out.links, progress.files()), (1, 0));
        // The chosen one itself may be a link.
        let chosen = source.join("to-secret");
        pack(&chosen, "to-secret", &mut Vec::new(), &progress).unwrap();
        assert_eq!(progress.files(), 1);
    }

    #[test]
    fn a_missing_source_is_an_error() {
        let here = folder();
        let source = here.path().join("nothing");
        let result = pack(&source, "nothing", &mut Vec::new(), &Progress::default());
        assert!(result.is_err());
    }
}
