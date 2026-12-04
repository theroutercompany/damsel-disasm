//! What kind of file a path holds, from its first bytes. [`crate::load`]
//! reads the whole file before it looks at the magic; a caller that only
//! chooses a loader asks here.

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Fills `buffer` from the start of the file as far as the file goes and
/// returns the count.
fn read_prefix(path: &Path, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut file = File::open(path)?;
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

/// True when the file starts with a Mach-O magic: a thin Mach-O of
/// either word size and byte order, or a fat file. Reads 4 bytes. A file
/// that fails this is refused by [`crate::load`] as
/// `UnsupportedInputKind`; one that passes can still be refused (a
/// 32-bit file is) or malformed.
pub fn looks_like_macho<P: AsRef<Path>>(path: P) -> std::io::Result<bool> {
    let mut magic = [0u8; 4];
    let read = read_prefix(path.as_ref(), &mut magic)?;
    Ok(crate::loader::has_macho_magic(&magic[..read]))
}

/// True when `bytes` start with a Mach-O magic: the check of
/// [`looks_like_macho`] on bytes already read.
pub fn has_macho_magic(bytes: &[u8]) -> bool {
    crate::loader::has_macho_magic(bytes)
}

/// True when the file starts with the dyld shared cache magic `dyld_v1`.
/// Reads 7 bytes.
pub fn looks_like_shared_cache<P: AsRef<Path>>(path: P) -> std::io::Result<bool> {
    let mut magic = [0u8; 7];
    let read = read_prefix(path.as_ref(), &mut magic)?;
    Ok(read == 7 && &magic == b"dyld_v1")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_with(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("damsel-macho-peek-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("file");
        std::fs::write(&path, bytes).expect("write");
        path
    }

    #[test]
    fn the_magic_check_agrees_with_the_loader() {
        let cases: [(&str, &[u8]); 9] = [
            ("thin64", &[0xcf, 0xfa, 0xed, 0xfe, 0, 0, 0, 0]),
            ("thin64be", &[0xfe, 0xed, 0xfa, 0xcf, 0, 0, 0, 0]),
            ("thin32", &[0xce, 0xfa, 0xed, 0xfe, 0, 0, 0, 0]),
            ("fat", &[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 0]),
            ("fat64", &[0xca, 0xfe, 0xba, 0xbf, 0, 0, 0, 0]),
            ("elf", b"\x7fELF\x02\x01\x01\0"),
            ("cache", b"dyld_v1  arm64e\0"),
            ("short", &[0xcf, 0xfa, 0xed]),
            ("empty", &[]),
        ];
        for (name, bytes) in cases {
            let path = file_with(name, bytes);
            let by_peek = looks_like_macho(&path).expect("read");
            // The loader refuses every file that fails the check as an
            // unsupported input kind (it names the kind when it knows
            // one, such as a shared cache), and never calls the magic of
            // a file that passes unrecognized.
            let loaded = crate::load(&path);
            if by_peek {
                assert!(
                    !matches!(
                        &loaded,
                        Err(crate::MachoError::UnsupportedInputKind(message))
                            if message == "unrecognized Mach-O magic"
                    ),
                    "{name}"
                );
            } else {
                assert!(
                    matches!(loaded, Err(crate::MachoError::UnsupportedInputKind(_))),
                    "{name}"
                );
            }
            assert_eq!(by_peek, crate::loader::has_macho_magic(bytes), "{name}");
            assert_eq!(
                looks_like_shared_cache(&path).expect("read"),
                bytes.starts_with(b"dyld_v1"),
                "{name}"
            );
            std::fs::remove_file(&path).ok();
        }
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let path = std::env::temp_dir().join("damsel-macho-peek-no-such-file");
        assert!(looks_like_macho(&path).is_err());
        assert!(looks_like_shared_cache(&path).is_err());
    }
}
