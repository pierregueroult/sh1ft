//! What the commands' files need: a numbered name never taken twice, and a long text cut to
//! whole lines.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// A text cut to a limit: `text` holds the first whole lines that fit, `total` counts the
/// characters of the whole, `cut` says whether anything was left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cut {
    pub text: String,
    pub total: usize,
    pub cut: bool,
}

/// Writes `bytes` to `dir/name(n)`, `n` the first number from 1 whose file does not exist,
/// made with `create_new` (mode 0600): a file already there, a symlink included, is never
/// replaced nor followed, and two writers at once get two numbers.
pub fn write_numbered(
    dir: &Path,
    name: &dyn Fn(u64) -> String,
    bytes: &[u8],
) -> io::Result<PathBuf> {
    let mut n = 1;
    loop {
        let path = dir.join(name(n));
        let created = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path);
        match created {
            Ok(mut file) => {
                file.write_all(bytes)?;
                return Ok(path);
            }
            // Taken, by an earlier file or by another writer meanwhile: the next number.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(error) => return Err(error),
        }
    }
}

/// `text` whole if it has at most `limit` characters, else its first whole lines that fit.
pub fn cut_lines(text: &str, limit: usize) -> Cut {
    let total = text.chars().count();
    if total <= limit {
        return Cut {
            text: text.to_owned(),
            total,
            cut: false,
        };
    }
    // Characters taken so far, each line's newline included but the last one's.
    let mut taken = 0;
    let mut end = 0;
    for (i, line) in text.split('\n').enumerate() {
        let separator = usize::from(i > 0);
        let length = separator + line.chars().count();
        if taken + length > limit {
            break;
        }
        taken += length;
        end += separator + line.len();
    }
    Cut {
        text: text[..end].to_owned(),
        total,
        cut: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sh1ft-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch folder");
        dir
    }

    #[test]
    fn cut_keeps_whole_lines() {
        let text = "- heading \"Brumelonde\"\n- button \"Réserver\"\n- link \"Spa\"";
        assert_eq!(
            cut_lines(text, 1_000),
            Cut {
                text: text.into(),
                total: 55,
                cut: false
            }
        );
        // The second line ends at character 42: a limit inside the third keeps two lines.
        let two = cut_lines(text, 50);
        assert_eq!(two.text, "- heading \"Brumelonde\"\n- button \"Réserver\"");
        assert_eq!((two.total, two.cut), (55, true));
        assert_eq!(cut_lines(text, 42).text, two.text, "exactly two lines fit");
        assert_eq!(cut_lines(text, 41).text, "- heading \"Brumelonde\"");
        assert!(!cut_lines(text, 55).cut, "the limit is inclusive");
        assert_eq!(
            cut_lines(text, 5).text,
            "",
            "a first line too long leaves nothing"
        );
    }

    #[test]
    fn numbered_files_never_replace() {
        let dir = scratch("numbered");
        let name = |n: u64| format!("snapshot-r{n}.yml");
        std::fs::write(dir.join("snapshot-r1.yml"), "kept").expect("an earlier file");
        // A symlink on number 2, to a file that does not exist: skipped, never followed.
        let target = dir.join("elsewhere.yml");
        std::os::unix::fs::symlink(&target, dir.join("snapshot-r2.yml")).expect("symlink");

        let writers: Vec<_> = (0..2)
            .map(|i| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    write_numbered(&dir, &name, format!("writer {i}").as_bytes()).expect("write")
                })
            })
            .collect();
        let mut paths: Vec<PathBuf> = writers
            .into_iter()
            .map(|w| w.join().expect("writer"))
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            [dir.join("snapshot-r3.yml"), dir.join("snapshot-r4.yml")]
        );
        let mut contents: Vec<String> = paths
            .iter()
            .map(|p| std::fs::read_to_string(p).expect("read"))
            .collect();
        contents.sort();
        assert_eq!(contents, ["writer 0", "writer 1"]);
        assert_eq!(
            std::fs::read_to_string(dir.join("snapshot-r1.yml")).expect("read"),
            "kept"
        );
        assert!(!target.exists(), "the symlink was not followed");
        let mode = std::fs::metadata(&paths[0])
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
