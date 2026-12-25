//! On-disk format: a 16-byte header followed by frames, one frame per committed transaction.
//!
//! ```text
//! header  "GRAPHDB\0" | version u32 | reserved u32
//! frame   len u32 | crc32(payload) u32 | crc32(previous 8 bytes) u32 | payload
//! ```
//!
//! A frame is either completely valid or it never happened, which makes commits atomic.
//! The separate frame-header checksum lets us tell an interrupted final write (safe to
//! discard) from damage in the middle of the file (must be reported, never discarded).

use crate::error::{Error, Result};
use crate::store::{Entity, Props, Sym};
use crate::value::{NodeId, RelId, Value};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"GRAPHDB\0";
const VERSION: u32 = 1;
const HEADER: u64 = 16;
const FRAME_HEADER: usize = 12;

fn file_header() -> [u8; HEADER as usize] {
    let mut h = [0; HEADER as usize];
    h[..8].copy_from_slice(MAGIC);
    h[8..12].copy_from_slice(&VERSION.to_le_bytes());
    h
}

pub(crate) struct LogFile {
    file: File,
    path: PathBuf,
    len: u64,
    sync: bool,
    unusable: bool,
}

impl LogFile {
    /// Opens or creates the file, passing each committed payload to `replay`.
    pub fn open(
        path: &Path,
        sync: bool,
        mut replay: impl FnMut(&[u8]) -> std::result::Result<(), String>,
    ) -> Result<LogFile> {
        let file = open_locked(path)?;
        let size = file.metadata()?.len();
        let mut log = LogFile { file, path: path.to_owned(), len: 0, sync, unusable: false };

        let mut head = vec![0; size.min(HEADER) as usize];
        log.file.read_exact(&mut head)?;
        let expected = file_header();
        if size < HEADER {
            if head != expected[..head.len()] {
                return Err(Error::NotADatabase);
            }
            // New, or creation was interrupted before the header was complete.
            log.file.set_len(0)?;
            log.file.seek(SeekFrom::Start(0))?;
            log.file.write_all(&expected)?;
            log.file.sync_all()?;
            sync_dir(path)?;
            log.len = HEADER;
            return Ok(log);
        }
        if head[..8] != *MAGIC {
            return Err(Error::NotADatabase);
        }
        let version = u32::from_le_bytes(head[8..12].try_into().unwrap());
        if version != VERSION {
            return Err(Error::UnsupportedVersion(version));
        }

        let mut pos = HEADER;
        let mut r = BufReader::with_capacity(1 << 20, &log.file);
        let mut payload = Vec::new();
        while pos < size {
            let corrupt = |m: &str| Error::Corrupt { offset: pos, message: m.into() };
            let left = size - pos;
            if left < FRAME_HEADER as u64 {
                break;
            }
            let mut h = [0u8; FRAME_HEADER];
            r.read_exact(&mut h)?;
            let word = |i: usize| u32::from_le_bytes(h[i..i + 4].try_into().unwrap());
            if crc32fast::hash(&h[..8]) != word(8) {
                // Some file systems extend a file with zeros before the data arrives.
                if h == [0; FRAME_HEADER] && rest_is_zero(&mut r)? {
                    break;
                }
                return Err(corrupt("bad frame header"));
            }
            let len = word(0);
            let end = pos + FRAME_HEADER as u64 + u64::from(len);
            if end > size {
                break;
            }
            payload.resize(len as usize, 0);
            r.read_exact(&mut payload)?;
            if crc32fast::hash(&payload) != word(4) {
                if end == size {
                    break;
                }
                return Err(corrupt("checksum mismatch"));
            }
            replay(&payload).map_err(|m| corrupt(&m))?;
            pos = end;
        }
        drop(r);
        if pos < size {
            log.file.set_len(pos)?;
            log.file.sync_all()?;
        }
        log.file.seek(SeekFrom::Start(pos))?;
        log.len = pos;
        Ok(log)
    }

    pub fn len(&self) -> u64 {
        self.len
    }
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one transaction. On error the file is back at its previous committed state.
    pub fn append(&mut self, payload: &[u8]) -> Result<()> {
        if self.unusable {
            return Err(Error::Unusable);
        }
        let frame = frame(payload)?;
        let written = self.file.write_all(&frame).and_then(|()| {
            if self.sync { self.file.sync_data() } else { Ok(()) }
        });
        if let Err(e) = written {
            let undone = self
                .file
                .set_len(self.len)
                .and_then(|()| self.file.seek(SeekFrom::Start(self.len)))
                .and_then(|_| self.file.sync_all());
            self.unusable = undone.is_err();
            return Err(e.into());
        }
        self.len += frame.len() as u64;
        Ok(())
    }

    /// Atomically replaces the whole file with the given payloads.
    pub fn replace(&mut self, write: impl FnOnce(&mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()>) -> Result<()> {
        if self.unusable {
            return Err(Error::Unusable);
        }
        let mut tmp = self.path.clone().into_os_string();
        tmp.push("-compact");
        let tmp = PathBuf::from(tmp);
        let result = (|| {
            let mut file =
                OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&tmp)?;
            // Hold the lock before the file becomes visible under the real name.
            lock(&file)?;
            file.write_all(&file_header())?;
            let mut len = HEADER;
            write(&mut |payload| {
                let f = frame(payload)?;
                file.write_all(&f)?;
                len += f.len() as u64;
                Ok(())
            })?;
            file.sync_all()?;
            std::fs::rename(&tmp, &self.path)?;
            Ok((file, len))
        })();
        match result {
            Ok((file, len)) => {
                self.file = file;
                self.len = len;
                // Without a durable rename a crash could bring the old file back and lose
                // later commits, so refuse further writes if this fails.
                let synced = sync_dir(&self.path);
                self.unusable = synced.is_err();
                synced
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }
}

fn frame(payload: &[u8]) -> Result<Vec<u8>> {
    let len = u32::try_from(payload.len())
        .map_err(|_| Error::Query("The transaction is larger than 4 GB; split it up".into()))?;
    let mut f = Vec::with_capacity(FRAME_HEADER + payload.len());
    f.extend(len.to_le_bytes());
    f.extend(crc32fast::hash(payload).to_le_bytes());
    f.extend(crc32fast::hash(&f).to_le_bytes());
    f.extend(payload);
    Ok(f)
}

fn rest_is_zero(r: &mut impl Read) -> Result<bool> {
    let mut buf = [0u8; 8192];
    loop {
        match r.read(&mut buf)? {
            0 => return Ok(true),
            n if buf[..n].iter().any(|&b| b != 0) => return Ok(false),
            _ => {}
        }
    }
}

fn lock(file: &File) -> Result<()> {
    file.try_lock().map_err(|e| match e {
        TryLockError::WouldBlock => Error::Locked,
        TryLockError::Error(e) => Error::Io(e),
    })
}

fn open_locked(path: &Path) -> Result<File> {
    loop {
        let file =
            OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        lock(&file)?;
        // A compaction elsewhere may have replaced the file between open and lock.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            match std::fs::metadata(path) {
                Ok(m) if m.ino() == file.metadata()?.ino() => {}
                _ => continue,
            }
        }
        return Ok(file);
    }
}

fn sync_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// One logical change. Payloads are a plain sequence of these.
#[derive(Debug)]
pub(crate) enum Op {
    /// Defines the next symbol number.
    Symbol(String),
    /// Keeps ids of deleted entities from being reused after compaction.
    Counters { nodes: u64, rels: u64 },
    CreateNode { id: NodeId, labels: Vec<Sym>, props: Props },
    CreateRel { id: RelId, ty: Sym, from: NodeId, to: NodeId, props: Props },
    DeleteNode(NodeId),
    DeleteRel(RelId),
    /// A null value removes the property.
    SetProp { entity: Entity, key: Sym, value: Value },
    SetLabel { node: NodeId, label: Sym, on: bool },
    CreateIndex { name: String, label: Sym, key: Sym, unique: bool },
    DropIndex(String),
}

fn put_uint(b: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        b.push(v as u8 | 0x80);
        v >>= 7;
    }
    b.push(v as u8);
}
fn put_str(b: &mut Vec<u8>, s: &str) {
    put_uint(b, s.len() as u64);
    b.extend(s.as_bytes());
}
fn put_value(b: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Bool(false) => b.push(1),
        Value::Bool(true) => b.push(2),
        Value::Int(i) => {
            b.push(3);
            put_uint(b, ((i << 1) ^ (i >> 63)) as u64);
        }
        Value::Float(f) => {
            b.push(4);
            b.extend(f.to_le_bytes());
        }
        Value::String(s) => {
            b.push(5);
            put_str(b, s);
        }
        Value::List(l) => {
            b.push(6);
            put_uint(b, l.len() as u64);
            l.iter().for_each(|v| put_value(b, v));
        }
        // The store only accepts storable values; null means "remove".
        _ => b.push(0),
    }
}
fn put_props(b: &mut Vec<u8>, props: &Props) {
    put_uint(b, props.len() as u64);
    for (k, v) in props {
        put_uint(b, (*k).into());
        put_value(b, v);
    }
}

impl Op {
    pub fn encode(&self, b: &mut Vec<u8>) {
        match self {
            Op::Symbol(s) => {
                b.push(1);
                put_str(b, s);
            }
            Op::Counters { nodes, rels } => {
                b.push(2);
                put_uint(b, *nodes);
                put_uint(b, *rels);
            }
            Op::CreateNode { id, labels, props } => encode_node(b, *id, labels, props),
            Op::CreateRel { id, ty, from, to, props } => encode_rel(b, *id, *ty, *from, *to, props),
            Op::DeleteNode(n) => {
                b.push(5);
                put_uint(b, n.0);
            }
            Op::DeleteRel(r) => {
                b.push(6);
                put_uint(b, r.0);
            }
            Op::SetProp { entity, key, value } => {
                let (tag, id) = match entity {
                    Entity::Node(n) => (7, n.0),
                    Entity::Rel(r) => (8, r.0),
                };
                b.push(tag);
                put_uint(b, id);
                put_uint(b, (*key).into());
                put_value(b, value);
            }
            Op::SetLabel { node, label, on } => {
                b.push(if *on { 9 } else { 10 });
                put_uint(b, node.0);
                put_uint(b, (*label).into());
            }
            Op::CreateIndex { name, label, key, unique } => {
                b.push(11);
                put_str(b, name);
                put_uint(b, (*label).into());
                put_uint(b, (*key).into());
                b.push((*unique).into());
            }
            Op::DropIndex(name) => {
                b.push(12);
                put_str(b, name);
            }
        }
    }
}

// Borrowing encoders for the two hot operations.
pub(crate) fn encode_node(b: &mut Vec<u8>, id: NodeId, labels: &[Sym], props: &Props) {
    b.push(3);
    put_uint(b, id.0);
    put_uint(b, labels.len() as u64);
    labels.iter().for_each(|l| put_uint(b, (*l).into()));
    put_props(b, props);
}
pub(crate) fn encode_rel(b: &mut Vec<u8>, id: RelId, ty: Sym, from: NodeId, to: NodeId, props: &Props) {
    b.push(4);
    put_uint(b, id.0);
    put_uint(b, ty.into());
    put_uint(b, from.0);
    put_uint(b, to.0);
    put_props(b, props);
}

/// Decodes a payload; every read is bounds-checked.
pub(crate) struct Decoder<'a>(pub &'a [u8]);
type Dec<T> = std::result::Result<T, String>;

impl<'a> Decoder<'a> {
    fn bytes(&mut self, n: usize) -> Dec<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or("unexpected end of record")?;
        self.0 = b;
        Ok(a)
    }
    fn byte(&mut self) -> Dec<u8> {
        Ok(self.bytes(1)?[0])
    }
    fn uint(&mut self) -> Dec<u64> {
        let mut v = 0;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            v |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Ok(v);
            }
        }
        Err("bad integer".into())
    }
    fn sym(&mut self) -> Dec<Sym> {
        self.uint()?.try_into().map_err(|_| "bad symbol".into())
    }
    fn str(&mut self) -> Dec<&'a str> {
        let n = self.uint()? as usize;
        std::str::from_utf8(self.bytes(n)?).map_err(|_| "bad text".into())
    }
    fn value(&mut self, nested: bool) -> Dec<Value> {
        Ok(match self.byte()? {
            0 => Value::Null,
            1 => Value::Bool(false),
            2 => Value::Bool(true),
            3 => {
                let z = self.uint()?;
                Value::Int((z >> 1) as i64 ^ -((z & 1) as i64))
            }
            4 => Value::Float(f64::from_le_bytes(self.bytes(8)?.try_into().unwrap())),
            5 => self.str()?.into(),
            6 if !nested => {
                let n = self.uint()?;
                Value::list((0..n).map(|_| self.value(true)).collect::<Dec<_>>()?)
            }
            t => return Err(format!("unknown value tag {t}")),
        })
    }
    fn props(&mut self) -> Dec<Props> {
        let n = self.uint()?;
        (0..n).map(|_| Ok((self.sym()?, self.value(false)?))).collect()
    }

    pub fn next(&mut self) -> Dec<Option<Op>> {
        if self.0.is_empty() {
            return Ok(None);
        }
        Ok(Some(match self.byte()? {
            1 => Op::Symbol(self.str()?.into()),
            2 => Op::Counters { nodes: self.uint()?, rels: self.uint()? },
            3 => {
                let id = NodeId(self.uint()?);
                let n = self.uint()?;
                let labels = (0..n).map(|_| self.sym()).collect::<Dec<_>>()?;
                Op::CreateNode { id, labels, props: self.props()? }
            }
            4 => Op::CreateRel {
                id: RelId(self.uint()?),
                ty: self.sym()?,
                from: NodeId(self.uint()?),
                to: NodeId(self.uint()?),
                props: self.props()?,
            },
            5 => Op::DeleteNode(NodeId(self.uint()?)),
            6 => Op::DeleteRel(RelId(self.uint()?)),
            t @ (7 | 8) => {
                let id = self.uint()?;
                let entity = if t == 7 { Entity::Node(NodeId(id)) } else { Entity::Rel(RelId(id)) };
                Op::SetProp { entity, key: self.sym()?, value: self.value(false)? }
            }
            t @ (9 | 10) => {
                Op::SetLabel { node: NodeId(self.uint()?), label: self.sym()?, on: t == 9 }
            }
            11 => Op::CreateIndex {
                name: self.str()?.into(),
                label: self.sym()?,
                key: self.sym()?,
                unique: self.byte()? != 0,
            },
            12 => Op::DropIndex(self.str()?.into()),
            t => return Err(format!("unknown record type {t}")),
        }))
    }
}
