//! Varint helpers for the packed schema.

pub fn put_uvar(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

pub fn put_ivar(out: &mut Vec<u8>, v: i64) {
    put_uvar(out, ((v << 1) ^ (v >> 63)) as u64);
}

pub struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Reader { b, i: 0 }
    }
    pub fn done(&self) -> bool {
        self.i >= self.b.len()
    }
    pub fn uvar(&mut self) -> u64 {
        let mut v = 0u64;
        let mut sh = 0;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            v |= ((c & 0x7f) as u64) << sh;
            if c < 0x80 {
                break;
            }
            sh += 7;
        }
        v
    }
    pub fn ivar(&mut self) -> i64 {
        let u = self.uvar();
        ((u >> 1) as i64) ^ -((u & 1) as i64)
    }
}
