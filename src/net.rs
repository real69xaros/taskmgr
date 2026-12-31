//! Per-socket TCP byte counters through NETLINK_SOCK_DIAG (what `ss -ti` uses).

pub struct SockDiag {
    fd: i32,
    buf: Vec<u8>,
}

fn u16_at(b: &[u8], o: usize) -> usize {
    u16::from_ne_bytes([b[o], b[o + 1]]) as usize
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_ne_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_ne_bytes(b[o..o + 8].try_into().unwrap())
}

impl SockDiag {
    pub fn new() -> Option<Self> {
        let fd = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_SOCK_DIAG) };
        if fd < 0 {
            return None;
        }
        let tv = libc::timeval { tv_sec: 0, tv_usec: 200_000 };
        unsafe { libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_RCVTIMEO, (&raw const tv).cast(), size_of_val(&tv) as u32) };
        Some(SockDiag { fd, buf: vec![0; 64 * 1024] })
    }

    /// (socket inode, bytes sent + received) of every non-loopback TCP connection
    pub fn tcp(&mut self) -> Vec<(u32, u64)> {
        let mut out = Vec::new();
        for fam in [libc::AF_INET, libc::AF_INET6] {
            // nlmsghdr (16) + inet_diag_req_v2 (56)
            let mut q = [0u8; 72];
            q[0..4].copy_from_slice(&72u32.to_ne_bytes());
            q[4..6].copy_from_slice(&20u16.to_ne_bytes()); // SOCK_DIAG_BY_FAMILY
            q[6..8].copy_from_slice(&0x301u16.to_ne_bytes()); // REQUEST | DUMP
            q[16] = fam as u8;
            q[17] = libc::IPPROTO_TCP as u8;
            q[18] = 1 << 1; // INET_DIAG_INFO
            q[20..24].copy_from_slice(&(!((1u32 << 10) | (1 << 6) | (1 << 7))).to_ne_bytes()); // not LISTEN, TIME_WAIT, CLOSE
            if unsafe { libc::send(self.fd, q.as_ptr().cast(), q.len(), 0) } < 0 {
                continue;
            }
            'recv: loop {
                let n = unsafe { libc::recv(self.fd, self.buf.as_mut_ptr().cast(), self.buf.len(), 0) };
                if n <= 0 {
                    break;
                }
                let b = &self.buf[..n as usize];
                let mut o = 0;
                while o + 16 <= b.len() {
                    let len = u32_at(b, o) as usize;
                    if len < 16 || o + len > b.len() {
                        break 'recv;
                    }
                    match u16_at(b, o + 4) {
                        2 | 3 => break 'recv, // ERROR | DONE
                        _ => out.extend(parse(&b[o + 16..o + len])),
                    }
                    o += len.next_multiple_of(4);
                }
            }
        }
        out
    }
}

impl Drop for SockDiag {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

fn parse(m: &[u8]) -> Option<(u32, u64)> {
    if m.len() < 72 {
        return None;
    }
    let dst = &m[24..40];
    let v4 = m[0] as i32 == libc::AF_INET;
    let mapped = dst[..12] == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff];
    if (v4 && dst[0] == 127) || (!v4 && (dst[..15] == [0; 15] && dst[15] == 1 || mapped && dst[12] == 127)) {
        return None;
    }
    let inode = u32_at(m, 68);
    let mut o = 72;
    while o + 4 <= m.len() {
        let len = u16_at(m, o);
        if len < 4 || o + len > m.len() {
            break;
        }
        // tcp_info: tcpi_bytes_acked at 120, tcpi_bytes_received at 128
        if u16_at(m, o + 2) == 2 && len >= 4 + 136 {
            return Some((inode, u64_at(m, o + 124) + u64_at(m, o + 132)));
        }
        o += len.next_multiple_of(4);
    }
    None
}
