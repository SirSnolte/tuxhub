//! Finds files with the same content: first by size, then by their
//! beginning, then byte by byte.

use super::scan::PersonalFile;
use std::collections::HashMap;
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

const HEAD: usize = 64 * 1024;
const CHUNK: usize = 256 * 1024;

fn read_full(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

fn head(path: &Path) -> io::Result<u64> {
    let mut buf = vec![0; HEAD];
    let n = read_full(&mut File::open(path)?, &mut buf)?;
    let mut h = DefaultHasher::new();
    buf[..n].hash(&mut h);
    Ok(h.finish())
}

/// Compares two files byte by byte.
pub fn same_content(a: &Path, b: &Path, stop: &AtomicBool) -> io::Result<bool> {
    let (mut fa, mut fb) = (File::open(a)?, File::open(b)?);
    let (mut ba, mut bb) = (vec![0; CHUNK], vec![0; CHUNK]);
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let (na, nb) = (read_full(&mut fa, &mut ba)?, read_full(&mut fb, &mut bb)?);
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

/// Sets of files with the same content, the largest gain first. `progress`
/// gets the share that is done.
pub fn find(
    files: &[PersonalFile],
    stop: &AtomicBool,
    mut progress: impl FnMut(f64),
) -> Vec<Vec<PersonalFile>> {
    let mut sizes: HashMap<u64, Vec<&PersonalFile>> = HashMap::new();
    let mut seen = std::collections::HashSet::new();
    // Two names of one file are no duplicates.
    for f in files
        .iter()
        .filter(|f| seen.insert((f.ident.dev, f.ident.ino)))
    {
        sizes.entry(f.ident.len).or_default().push(f);
    }
    sizes.retain(|_, v| v.len() > 1);
    let total: u64 = sizes.iter().map(|(len, v)| len * v.len() as u64).sum();
    let (mut done, mut sets) = (0u64, Vec::new());
    for (len, group) in sizes {
        let count = group.len() as u64;
        let mut heads: HashMap<u64, Vec<&PersonalFile>> = HashMap::new();
        for f in group {
            if stop.load(Ordering::Relaxed) {
                return Vec::new();
            }
            if let Ok(h) = head(&f.path) {
                heads.entry(h).or_default().push(f);
            }
        }
        for same_head in heads.into_values().filter(|v| v.len() > 1) {
            let mut classes: Vec<Vec<&PersonalFile>> = Vec::new();
            for f in same_head {
                if stop.load(Ordering::Relaxed) {
                    return Vec::new();
                }
                let class = classes
                    .iter_mut()
                    .find(|c| same_content(&c[0].path, &f.path, stop).unwrap_or(false));
                match class {
                    Some(c) => c.push(f),
                    None => classes.push(vec![f]),
                }
            }
            sets.extend(
                classes
                    .into_iter()
                    .filter(|c| c.len() > 1)
                    .map(|c| c.into_iter().cloned().collect::<Vec<_>>()),
            );
        }
        done += len * count;
        progress(done as f64 / total.max(1) as f64);
    }
    if stop.load(Ordering::Relaxed) {
        return Vec::new();
    }
    sets.sort_by_key(|s| std::cmp::Reverse(s[0].size * (s.len() as u64 - 1)));
    sets
}
