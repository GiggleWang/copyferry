//! What copyferry adds. Alone in its file, because the mark is for the whole
//! program.
#![cfg(unix)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
use std::os::fd::AsRawFd;

use noq_udp::{EcnCodepoint, Transmit, UdpSocketState, mark};

const ON: libc::c_int = 1;

fn option(socket: &UdpSocket, level: libc::c_int, name: libc::c_int) {
    let value = std::ptr::from_ref(&ON).cast();
    let len = size_of::<libc::c_int>() as libc::socklen_t;
    let result = unsafe { libc::setsockopt(socket.as_raw_fd(), level, name, value, len) };
    assert_eq!(result, 0, "{}", std::io::Error::last_os_error());
}

/// Receives a packet and returns its traffic class.
fn traffic_class(socket: &UdpSocket) -> u8 {
    let mut data = [0u8; 2000];
    let mut control = [0u64; 16];
    let mut iov = libc::iovec {
        iov_base: data.as_mut_ptr().cast(),
        iov_len: data.len(),
    };
    unsafe {
        let mut header: libc::msghdr = std::mem::zeroed();
        header.msg_iov = &mut iov;
        header.msg_iovlen = 1;
        header.msg_control = control.as_mut_ptr().cast();
        header.msg_controllen = size_of_val(&control) as _;
        let n = libc::recvmsg(socket.as_raw_fd(), &mut header, 0);
        assert!(n > 0, "{}", std::io::Error::last_os_error());
        let mut c = libc::CMSG_FIRSTHDR(&header);
        while !c.is_null() {
            let data = libc::CMSG_DATA(c);
            match ((*c).cmsg_level, (*c).cmsg_type) {
                (libc::IPPROTO_IP, libc::IP_TOS | libc::IP_RECVTOS) => return *data,
                (libc::IPPROTO_IPV6, libc::IPV6_TCLASS) => {
                    return data.cast::<libc::c_int>().read_unaligned() as u8;
                }
                _ => c = libc::CMSG_NXTHDR(&header, c),
            }
        }
    }
    panic!("no traffic class");
}

fn arrives_as(ip: IpAddr, segments: usize) -> u8 {
    let to = UdpSocket::bind((ip, 0)).unwrap();
    to.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    match ip {
        IpAddr::V4(_) => option(&to, libc::IPPROTO_IP, libc::IP_RECVTOS),
        IpAddr::V6(_) => option(&to, libc::IPPROTO_IPV6, libc::IPV6_RECVTCLASS),
    }
    let from = UdpSocket::bind((ip, 0)).unwrap();
    let state = UdpSocketState::new((&from).into()).unwrap();
    let segments = segments.min(state.max_gso_segments().get());
    let transmit = Transmit {
        destination: to.local_addr().unwrap(),
        ecn: Some(EcnCodepoint::Ect0),
        contents: &vec![7; 1000 * segments],
        segment_size: (segments > 1).then_some(1000),
        src_ip: None,
    };
    state.try_send((&from).into(), &transmit).unwrap();
    traffic_class(&to)
}

#[test]
fn packets_carry_the_mark() {
    let ect0 = EcnCodepoint::Ect0 as u8;
    for (given, expected) in [
        (0, ect0),
        (0x88, 0x88 | ect0),
        (0x8b, 0x88 | ect0),
        (0, ect0),
    ] {
        mark(given);
        for ip in [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()] {
            for segments in [1, 3] {
                assert_eq!(arrives_as(ip, segments), expected, "{given:#x} {ip}");
            }
        }
    }
}
