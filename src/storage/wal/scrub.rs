//! Linux immutable-generation scan. Pin file descriptions, not the publication
//! lock, while walking both WALs and checking the two images page by page.
use super::*;
use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use std::io::{self, BufReader};

type Images = BTreeMap<String, File>;

fn pin(root: PathBuf, redo: bool) -> Result<Images> {
    if !fs::symlink_metadata(&root)?.is_dir() {
        return Err("invalid generation directory".into());
    }
    let mut images = Images::new();
    let mut journal = false;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err("invalid generation entry".into());
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "invalid filename")?;
        if redo && name == ".journal" {
            journal = true;
            continue;
        }
        if name.starts_with('.')
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
        {
            return Err("invalid image name".into());
        }
        images.insert(name, File::open(entry.path())?);
    }
    if redo && !journal {
        return Err("missing redo journal".into());
    }
    Ok(images)
}

struct Pair {
    primary: File,
    mirror: File,
    hash: crc32fast::Hasher,
    buffer: Vec<u8>,
}
impl Read for Pair {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let limit = out.len().min(self.buffer.len());
        let n = self.primary.read(&mut out[..limit])?;
        self.mirror.read_exact(&mut self.buffer[..n])?;
        if self.buffer[..n] != out[..n] || (n == 0 && self.mirror.read(&mut self.buffer[..1])? != 0)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "WAL mirror mismatch",
            ));
        }
        self.hash.update(&out[..n]);
        Ok(n)
    }
}

enum Check<'a> {
    Log(&'a str, Images, Images),
    Files(Images, Images),
    Image(File, File),
    Pages(u64, File, File),
}

impl<'de> DeserializeSeed<'de> for Check<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        match self {
            Self::Pages(..) => d.deserialize_seq(self),
            _ => d.deserialize_map(self),
        }
    }
}

impl<'de> Visitor<'de> for Check<'_> {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a DSW2 manifest")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> std::result::Result<(), M::Error> {
        match self {
            Self::Log(generation, live, redo) => {
                let mut files = Some(Self::Files(live, redo));
                let mut matched = false;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "generation" if !matched => {
                            if map.next_value::<String>()? != generation {
                                return Err(Error::custom("generation mismatch"));
                            }
                            matched = true;
                        }
                        "files" => map.next_value_seed(
                            files
                                .take()
                                .ok_or_else(|| Error::custom("duplicate files"))?,
                        )?,
                        _ => return Err(Error::custom("invalid WAL field")),
                    }
                }
                if !matched || files.is_some() {
                    return Err(Error::custom("incomplete WAL"));
                }
            }
            Self::Files(mut live, mut redo) => {
                while let Some(name) = map.next_key::<String>()? {
                    let (Some(a), Some(b)) = (live.remove(&name), redo.remove(&name)) else {
                        return Err(Error::custom(format!("missing or duplicate image {name}")));
                    };
                    map.next_value_seed(Self::Image(a, b))?;
                }
                if !live.is_empty() || !redo.is_empty() {
                    return Err(Error::custom("untracked image"));
                }
            }
            Self::Image(a, b) => {
                let len = a.metadata().map_err(Error::custom)?.len();
                if b.metadata().map_err(Error::custom)?.len() != len {
                    return Err(Error::custom("redo length mismatch"));
                }
                let mut pages = Some(Self::Pages(len, a, b));
                let mut length = None;
                let mut modified = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "len" if length.is_none() => length = Some(map.next_value::<u64>()?),
                        "modified" if modified.is_none() => {
                            modified = Some(map.next_value::<SystemTime>()?)
                        }
                        "pages" => map.next_value_seed(
                            pages
                                .take()
                                .ok_or_else(|| Error::custom("duplicate pages"))?,
                        )?,
                        _ => return Err(Error::custom("invalid image field")),
                    }
                }
                if length != Some(len) || modified.is_none() || pages.is_some() {
                    return Err(Error::custom("invalid image metadata"));
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> std::result::Result<(), S::Error> {
        let Self::Pages(mut left, a, b) = self else {
            unreachable!()
        };
        let mut copies = [BufReader::new(a), BufReader::new(b)];
        let mut buf = [0; PAGE_SIZE];
        while let Some(crc) = seq.next_element::<u32>()? {
            if left == 0 {
                return Err(Error::custom("excess page checksum"));
            }
            let page = &mut buf[..left.min(PAGE_SIZE as u64) as usize];
            for file in &mut copies {
                file.read_exact(page).map_err(Error::custom)?;
                if crc32fast::hash(page) != crc {
                    return Err(Error::custom("image checksum mismatch"));
                }
            }
            left -= page.len() as u64;
        }
        if left != 0 {
            return Err(Error::custom("missing page checksum"));
        }
        for file in &mut copies {
            if file.read(&mut buf[..1]).map_err(Error::custom)? != 0 {
                return Err(Error::custom("image grew"));
            }
        }
        Ok(())
    }
}

pub fn run(base: &Path) -> Result<()> {
    let lock = File::open(base.join("publication.lock"))?;
    lock.lock_shared()?;
    let generation = fs::read_to_string(base.join("current-generation"))?;
    if !generation_name(&generation) {
        return Err("invalid generation".into());
    }
    let live = pin(base.join(&generation), false)?;
    let redo = pin(dir(base, &generation), true)?;
    let pair = open_pair(base)?;
    drop(lock);
    decode_pair(pair, Check::Log(&generation, live, redo))
}

pub(super) fn read_log(base: &Path) -> Result<Log> {
    validate_log(decode_pair(
        open_pair(base)?,
        std::marker::PhantomData::<Log>,
    )?)
}

fn open_pair(base: &Path) -> Result<Pair> {
    Ok(Pair {
        primary: File::open(base.join("commit.wal"))?,
        mirror: File::open(base.join("commit.mirror"))?,
        hash: crc32fast::Hasher::new(),
        buffer: vec![0; 65536],
    })
}

fn decode_pair<T, S>(mut pair: Pair, seed: S) -> Result<T>
where
    S: for<'de> DeserializeSeed<'de, Value = T>,
{
    let mut header = [0; 8];
    pair.read_exact(&mut header)?;
    if &header[..4] != b"DSW2" {
        return Err("expected DSW2".into());
    }
    pair.hash = crc32fast::Hasher::new();
    let mut decoder =
        serde_json::Deserializer::from_reader(BufReader::with_capacity(65536, &mut pair));
    let value = seed.deserialize(&mut decoder)?;
    decoder.end()?;
    if header[4..] != pair.hash.finalize().to_le_bytes() {
        return Err("WAL checksum mismatch".into());
    }
    Ok(value)
}
