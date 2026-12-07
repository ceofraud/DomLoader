//! Drives a worker against a scripted local server: plain TCP on 6667
//! (nothing listens on 6697 for 127.0.0.1 in a test run, so TLS fails
//! fast and the worker falls back).

use super::*;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;

/// Read lines from the worker until one starts with `prefix`.
fn expect(reader: &mut BufReader<std::net::TcpStream>, prefix: &str) -> String {
    let mut line = String::new();
    loop {
        line.clear();
        assert!(
            reader.read_line(&mut line).unwrap() > 0,
            "closed waiting for {prefix}"
        );
        if line.starts_with(prefix) {
            return line.trim_end().to_string();
        }
    }
}

/// End a scripted test: cancel its downloads, so its worker quits rather
/// than reconnecting to the next test's server on 6667 once this one's
/// is gone, and give it a moment to do so.
fn finish(cmds: Sender<Cmd>, ids: &[u64]) {
    for &id in ids {
        let _ = cmds.send(Cmd::Cancel(id));
    }
    drop(cmds);
    std::thread::sleep(Duration::from_millis(500));
}

/// Wait for an event `pick` accepts.
fn wait_for<T>(rx: &std::sync::mpsc::Receiver<Event>, pick: impl Fn(&Event) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(e) = rx.recv_timeout(Duration::from_millis(100)) {
            if let Some(t) = pick(&e) {
                return t;
            }
        }
    }
    panic!("event never came");
}

#[test]
#[ignore = "binds port 6667 on localhost; run with --test-threads=1"]
fn a_second_download_from_a_joined_channel_is_requested_too() {
    let listener = TcpListener::bind("127.0.0.1:6667").unwrap();
    let (tx, _rx) = std::sync::mpsc::channel();
    let cmds = spawn(
        "127.0.0.1".into(),
        1,
        "tester".into(),
        None,
        Sink::for_test(tx),
    );
    let job = |id, pack| Job {
        id,
        channel: "#packs".into(),
        bot: "Bot".into(),
        pack,
        dir: std::env::temp_dir(),
        passive: crate::dcc::Passive::default(),
    };
    cmds.send(Cmd::Start(job(1, 7))).unwrap();
    let (sock, _) = listener.accept().unwrap();
    let mut out = sock.try_clone().unwrap();
    let mut reader = BufReader::new(sock);
    expect(&mut reader, "USER");
    out.write_all(b":srv 001 tester :hi\r\n:srv 376 tester :end\r\n")
        .unwrap();
    expect(&mut reader, "JOIN #packs");
    out.write_all(b":tester!u@h JOIN #packs\r\n").unwrap();
    assert_eq!(
        expect(&mut reader, "PRIVMSG Bot"),
        "PRIVMSG Bot :XDCC SEND #7"
    );
    cmds.send(Cmd::Start(job(2, 8))).unwrap();
    // no second JOIN: the next line is the request
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line.trim_end(), "PRIVMSG Bot :XDCC SEND #8");
    finish(cmds, &[1, 2]);
}

#[test]
#[ignore = "binds port 6667 on localhost; run with --test-threads=1"]
fn cancelling_one_request_leaves_the_others_at_the_bot() {
    let listener = TcpListener::bind("127.0.0.1:6667").unwrap();
    let (tx, _rx) = std::sync::mpsc::channel();
    let cmds = spawn(
        "127.0.0.1".into(),
        1,
        "tester".into(),
        None,
        Sink::for_test(tx),
    );
    let job = |id, pack| Job {
        id,
        channel: "#packs".into(),
        bot: "Bot".into(),
        pack,
        dir: std::env::temp_dir(),
        passive: crate::dcc::Passive::default(),
    };
    cmds.send(Cmd::Start(job(1, 7))).unwrap();
    cmds.send(Cmd::Start(job(2, 8))).unwrap();
    let (sock, _) = listener.accept().unwrap();
    let mut out = sock.try_clone().unwrap();
    let mut reader = BufReader::new(sock);
    expect(&mut reader, "USER");
    out.write_all(b":srv 001 tester :hi\r\n:srv 376 tester :end\r\n")
        .unwrap();
    expect(&mut reader, "JOIN #packs");
    out.write_all(b":tester!u@h JOIN #packs\r\n").unwrap();
    expect(&mut reader, "PRIVMSG Bot :XDCC SEND #7");
    expect(&mut reader, "PRIVMSG Bot :XDCC SEND #8");
    // the first goes, by its number; no XDCC CANCEL while #8 waits
    cmds.send(Cmd::Cancel(1)).unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line.trim_end(), "PRIVMSG Bot :XDCC REMOVE 7");
    // the last one goes with an XDCC CANCEL too
    cmds.send(Cmd::Cancel(2)).unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line.trim_end(), "PRIVMSG Bot :XDCC REMOVE 8");
    line.clear();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line.trim_end(), "PRIVMSG Bot :XDCC CANCEL");
    finish(cmds, &[]);
}

#[test]
#[ignore = "binds port 6667 on localhost; run with --test-threads=1"]
fn an_offer_made_while_waiting_to_ask_again_is_taken() {
    use std::io::Read as _;
    let dcc_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dcc_port = dcc_listener.local_addr().unwrap().port();
    let listener = TcpListener::bind("127.0.0.1:6667").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let dir = std::env::temp_dir().join(format!("domloader-wait-offer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cmds = spawn(
        "127.0.0.1".into(),
        1,
        "tester".into(),
        None,
        Sink::for_test(tx),
    );
    cmds.send(Cmd::Start(Job {
        id: 1,
        channel: "#packs".into(),
        bot: "Bot".into(),
        pack: 7,
        dir: dir.clone(),
        passive: crate::dcc::Passive::default(),
    }))
    .unwrap();
    let (sock, _) = listener.accept().unwrap();
    let mut out = sock.try_clone().unwrap();
    let mut reader = BufReader::new(sock);
    expect(&mut reader, "USER");
    out.write_all(b":srv 001 tester :hi\r\n:srv 376 tester :end\r\n")
        .unwrap();
    expect(&mut reader, "JOIN #packs");
    out.write_all(b":tester!u@h JOIN #packs\r\n").unwrap();
    expect(&mut reader, "PRIVMSG Bot");
    // "wait" puts the request back to Ready; then the bot sends anyway
    out.write_all(b":Bot!b@h NOTICE tester :Please wait 60 seconds\r\n")
        .unwrap();
    let offer = format!(
        ":Bot!b@h PRIVMSG tester :\u{1}DCC SEND hello.txt 2130706433 {dcc_port} 5\u{1}\r\n"
    );
    out.write_all(offer.as_bytes()).unwrap();
    let (mut peer, _) = dcc_listener.accept().unwrap();
    peer.write_all(b"hello").unwrap();
    let mut ack = [0u8; 4];
    peer.read_exact(&mut ack).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut done = false;
    while !done && Instant::now() < deadline {
        if let Ok(Event::Status { status, .. }) = rx.recv_timeout(Duration::from_millis(100)) {
            done = status == Status::Done;
        }
    }
    assert!(done);
    assert_eq!(std::fs::read(dir.join("hello.txt")).unwrap(), b"hello");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "binds port 6667 on localhost; run with --test-threads=1"]
fn identifies_to_an_existing_nick_without_taking_it() {
    let listener = TcpListener::bind("127.0.0.1:6667").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let cmds = spawn(
        "127.0.0.1".into(),
        1,
        "guest".into(),
        None,
        Sink::for_test(tx),
    );
    cmds.send(Cmd::Start(Job {
        id: 1,
        channel: "#regonly".into(),
        bot: "Bot".into(),
        pack: 3,
        dir: std::env::temp_dir(),
        passive: crate::dcc::Passive::default(),
    }))
    .unwrap();
    let (sock, _) = listener.accept().unwrap();
    let mut out = sock.try_clone().unwrap();
    let mut reader = BufReader::new(sock);
    expect(&mut reader, "USER");
    out.write_all(b":srv 001 guest :hi\r\n:srv 376 guest :end\r\n")
        .unwrap();
    expect(&mut reader, "JOIN #regonly");
    out.write_all(b":srv 477 guest #regonly :Cannot join channel (+R)\r\n")
        .unwrap();
    cmds.send(Cmd::Register {
        account: Account {
            nick: "nova123".into(),
            password: "Secret99xx".into(),
        },
        email: String::new(),
        new: false,
    })
    .unwrap();
    // straight to IDENTIFY, naming the account; no NICK first
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(
        line.trim_end(),
        "PRIVMSG NickServ :IDENTIFY nova123 Secret99xx"
    );
    out.write_all(b":NickServ!s@services NOTICE guest :You are now identified for nova123.\r\n")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut identified = false;
    while !identified && Instant::now() < deadline {
        if let Ok(Event::Account {
            update: AccountUpdate::Identified(_),
            ..
        }) = rx.recv_timeout(Duration::from_millis(100))
        {
            identified = true;
        }
    }
    assert!(identified);
    expect(&mut reader, "JOIN #regonly");
    finish(cmds, &[1]);
}

#[test]
#[ignore = "binds port 6667 on localhost; run with --test-threads=1"]
fn registers_a_nick_when_a_channel_requires_one() {
    let listener = TcpListener::bind("127.0.0.1:6667").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let cmds = spawn(
        "127.0.0.1".into(),
        1,
        "guest".into(),
        None,
        Sink::for_test(tx),
    );
    cmds.send(Cmd::Start(Job {
        id: 1,
        channel: "#regonly".into(),
        bot: "Bot".into(),
        pack: 3,
        dir: std::env::temp_dir(),
        passive: crate::dcc::Passive::default(),
    }))
    .unwrap();
    let (sock, _) = listener.accept().unwrap();
    let mut out = sock.try_clone().unwrap();
    let mut reader = BufReader::new(sock);
    expect(&mut reader, "USER");
    out.write_all(b":srv 001 guest :hi\r\n:srv 376 guest :end\r\n")
        .unwrap();
    expect(&mut reader, "JOIN #regonly");
    out.write_all(
        b":srv 477 guest #regonly :Cannot join channel (+R) - you need to be identified\r\n",
    )
    .unwrap();
    let channel = wait_for(&rx, |e| match e {
        Event::Account {
            update: AccountUpdate::Needed { channel },
            ..
        } => Some(channel.clone()),
        _ => None,
    });
    assert_eq!(channel, "#regonly");

    let account = Account {
        nick: "nova123".into(),
        password: "Secret99xx".into(),
    };
    cmds.send(Cmd::Register {
        account: account.clone(),
        email: "a@b.c".into(),
        new: true,
    })
    .unwrap();
    expect(&mut reader, "NICK nova123");
    out.write_all(b":guest!u@h NICK :nova123\r\n").unwrap();
    assert_eq!(
        expect(&mut reader, "PRIVMSG NickServ"),
        "PRIVMSG NickServ :REGISTER Secret99xx a@b.c"
    );
    out.write_all(
        b":NickServ!s@services NOTICE nova123 :Nickname nova123 registered.\r\n\
          :NickServ!s@services NOTICE nova123 :An email containing nickname activation instructions has been sent to a@b.c.\r\n",
    )
    .unwrap();
    wait_for(&rx, |e| {
        matches!(
            e,
            Event::Account {
                update: AccountUpdate::NeedsCode,
                ..
            }
        )
        .then_some(())
    });
    cmds.send(Cmd::Confirm(" ABC123 ".into())).unwrap();
    assert_eq!(
        expect(&mut reader, "PRIVMSG NickServ"),
        "PRIVMSG NickServ :CONFIRM ABC123"
    );
    out.write_all(b":NickServ!s@services NOTICE nova123 :Your account has been confirmed.\r\n")
        .unwrap();
    // identifies once confirmed
    let identify = expect(&mut reader, "PRIVMSG NickServ :IDENTIFY");
    assert_eq!(identify, "PRIVMSG NickServ :IDENTIFY Secret99xx");
    out.write_all(
        b":NickServ!s@services NOTICE nova123 :Password accepted - you are now recognized.\r\n",
    )
    .unwrap();
    let saved = wait_for(&rx, |e| match e {
        Event::Account {
            update: AccountUpdate::Identified(a),
            ..
        } => Some(a.clone()),
        _ => None,
    });
    assert_eq!(saved, account);
    // and carries on with the download
    expect(&mut reader, "JOIN #regonly");
    out.write_all(b":nova123!u@h JOIN #regonly\r\n").unwrap();
    assert_eq!(
        expect(&mut reader, "PRIVMSG Bot"),
        "PRIVMSG Bot :XDCC SEND #3"
    );
    finish(cmds, &[1]);
}

#[test]
#[ignore = "binds port 6667 on localhost; run with --test-threads=1"]
fn joins_a_required_channel_before_requesting() {
    let listener = TcpListener::bind("127.0.0.1:6667").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let cmds = spawn(
        "127.0.0.1".into(),
        1,
        "tester".into(),
        None,
        Sink::for_test(tx),
    );
    cmds.send(Cmd::Start(Job {
        id: 1,
        channel: "#packs".into(),
        bot: "Bot".into(),
        pack: 7,
        dir: std::env::temp_dir(),
        passive: crate::dcc::Passive::default(),
    }))
    .unwrap();
    let (sock, _) = listener.accept().unwrap();
    let mut out = sock.try_clone().unwrap();
    let mut reader = BufReader::new(sock);
    expect(&mut reader, "USER");
    out.write_all(b":srv 001 tester :hi\r\n:srv 376 tester :end\r\n")
        .unwrap();
    expect(&mut reader, "JOIN #packs");
    out.write_all(
        b":tester!u@h JOIN #packs\r\n:srv 332 tester #packs :Welcome | you must also be in #packs-chat to download\r\n",
    )
    .unwrap();
    expect(&mut reader, "JOIN #packs-chat");
    out.write_all(b":tester!u@h JOIN #packs-chat\r\n").unwrap();
    let request = expect(&mut reader, "PRIVMSG Bot");
    assert_eq!(request, "PRIVMSG Bot :XDCC SEND #7");
    finish(cmds, &[1]);
    let statuses: Vec<Status> = rx
        .try_iter()
        .filter_map(|e| match e {
            Event::Status { status, .. } => Some(status),
            _ => None,
        })
        .collect();
    assert!(statuses.contains(&Status::Requested));
}

#[test]
fn a_line_can_not_smuggle_in_another_command() {
    assert_eq!(wire_line("JOIN #a\r\nQUIT :x\0"), "JOIN #aQUIT :x\r\n");
    let long = format!("PRIVMSG x :{}", "é".repeat(400));
    let sent = wire_line(&long);
    assert!(
        sent.len() <= 512 && sent.ends_with("\r\n"),
        "{}",
        sent.len()
    );
}

#[test]
#[ignore = "binds port 6667 on localhost; run with --test-threads=1"]
fn a_cut_off_transfer_is_asked_for_again_and_resumed() {
    use std::io::Read as _;
    let dcc_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dcc_port = dcc_listener.local_addr().unwrap().port();
    let listener = TcpListener::bind("127.0.0.1:6667").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let dir = std::env::temp_dir().join(format!("domloader-cut-off-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cmds = spawn(
        "127.0.0.1".into(),
        1,
        "tester".into(),
        None,
        Sink::for_test(tx),
    );
    cmds.send(Cmd::Start(Job {
        id: 1,
        channel: "#packs".into(),
        bot: "Bot".into(),
        pack: 7,
        dir: dir.clone(),
        passive: crate::dcc::Passive::default(),
    }))
    .unwrap();
    let (sock, _) = listener.accept().unwrap();
    let mut out = sock.try_clone().unwrap();
    let mut reader = BufReader::new(sock);
    expect(&mut reader, "USER");
    out.write_all(b":srv 001 tester :hi\r\n:srv 376 tester :end\r\n")
        .unwrap();
    expect(&mut reader, "JOIN #packs");
    out.write_all(b":tester!u@h JOIN #packs\r\n").unwrap();
    expect(&mut reader, "PRIVMSG Bot :XDCC SEND #7");
    let offer = format!(
        ":Bot!b@h PRIVMSG tester :\u{1}DCC SEND data.bin 2130706433 {dcc_port} 10\u{1}\r\n"
    );
    out.write_all(offer.as_bytes()).unwrap();

    // the first connection breaks off after 4 of the 10 bytes
    let (mut peer, _) = dcc_listener.accept().unwrap();
    peer.write_all(b"0123").unwrap();
    let mut ack = [0u8; 4];
    peer.read_exact(&mut ack).unwrap();
    assert_eq!(u32::from_be_bytes(ack), 4);
    drop(peer);

    // asked again after a pause, and resumed from what arrived
    expect(&mut reader, "PRIVMSG Bot :XDCC SEND #7");
    out.write_all(offer.as_bytes()).unwrap();
    assert_eq!(
        expect(&mut reader, "PRIVMSG Bot :\u{1}DCC RESUME"),
        format!("PRIVMSG Bot :\u{1}DCC RESUME data.bin {dcc_port} 4\u{1}")
    );
    let accept = format!(":Bot!b@h PRIVMSG tester :\u{1}DCC ACCEPT data.bin {dcc_port} 4\u{1}\r\n");
    out.write_all(accept.as_bytes()).unwrap();
    let (mut peer, _) = dcc_listener.accept().unwrap();
    peer.write_all(b"456789").unwrap();
    loop {
        peer.read_exact(&mut ack).unwrap();
        if u32::from_be_bytes(ack) == 10 {
            break;
        }
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut done = false;
    while !done && Instant::now() < deadline {
        if let Ok(Event::Status { status, .. }) = rx.recv_timeout(Duration::from_millis(100)) {
            assert!(!matches!(status, Status::Failed(_)), "{status:?}");
            done = status == Status::Done;
        }
    }
    assert!(done);
    assert_eq!(std::fs::read(dir.join("data.bin")).unwrap(), b"0123456789");
    finish(cmds, &[]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "binds port 6667 on localhost; run with --test-threads=1"]
fn the_connection_and_channel_are_kept_while_receiving() {
    use std::io::Read as _;
    let dcc_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dcc_port = dcc_listener.local_addr().unwrap().port();
    let listener = TcpListener::bind("127.0.0.1:6667").unwrap();
    let (tx, _rx) = std::sync::mpsc::channel();
    let dir = std::env::temp_dir().join(format!("domloader-keep-irc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cmds = spawn(
        "127.0.0.1".into(),
        1,
        "tester".into(),
        None,
        Sink::for_test(tx),
    );
    cmds.send(Cmd::Start(Job {
        id: 1,
        channel: "#packs".into(),
        bot: "Bot".into(),
        pack: 7,
        dir: dir.clone(),
        passive: crate::dcc::Passive::default(),
    }))
    .unwrap();
    let (sock, _) = listener.accept().unwrap();
    let mut out = sock.try_clone().unwrap();
    let mut reader = BufReader::new(sock);
    expect(&mut reader, "USER");
    out.write_all(b":srv 001 tester :hi\r\n:srv 376 tester :end\r\n")
        .unwrap();
    expect(&mut reader, "JOIN #packs");
    out.write_all(b":tester!u@h JOIN #packs\r\n").unwrap();
    expect(&mut reader, "PRIVMSG Bot :XDCC SEND #7");
    let offer = format!(
        ":Bot!b@h PRIVMSG tester :\u{1}DCC SEND data.bin 2130706433 {dcc_port} 10\u{1}\r\n"
    );
    out.write_all(offer.as_bytes()).unwrap();
    let (mut peer, _) = dcc_listener.accept().unwrap();
    peer.write_all(b"0123").unwrap();
    let mut ack = [0u8; 4];
    peer.read_exact(&mut ack).unwrap();

    // the IRC connection drops mid-transfer: it comes back, into the channel
    drop(out);
    drop(reader);
    let (sock, _) = listener.accept().unwrap();
    let mut out = sock.try_clone().unwrap();
    let mut reader = BufReader::new(sock);
    expect(&mut reader, "USER");
    out.write_all(b":srv 001 tester :hi\r\n:srv 376 tester :end\r\n")
        .unwrap();
    expect(&mut reader, "JOIN #packs");

    peer.write_all(b"456789").unwrap();
    loop {
        peer.read_exact(&mut ack).unwrap();
        if u32::from_be_bytes(ack) == 10 {
            break;
        }
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(std::fs::read(dir.join("data.bin")).unwrap(), b"0123456789");
    finish(cmds, &[]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "binds port 6667 on localhost; run with --test-threads=1"]
fn a_required_channel_refusing_us_after_the_request_does_not_ask_for_a_nick() {
    let listener = TcpListener::bind("127.0.0.1:6667").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let cmds = spawn(
        "127.0.0.1".into(),
        1,
        "tester".into(),
        None,
        Sink::for_test(tx),
    );
    cmds.send(Cmd::Start(Job {
        id: 1,
        channel: "#packs".into(),
        bot: "Bot".into(),
        pack: 7,
        dir: std::env::temp_dir(),
        passive: crate::dcc::Passive::default(),
    }))
    .unwrap();
    let (sock, _) = listener.accept().unwrap();
    let mut out = sock.try_clone().unwrap();
    let mut reader = BufReader::new(sock);
    expect(&mut reader, "USER");
    out.write_all(b":srv 001 tester :hi\r\n:srv 376 tester :end\r\n")
        .unwrap();
    expect(&mut reader, "JOIN #packs");
    out.write_all(b":tester!u@h JOIN #packs\r\n:srv 353 tester = #packs :tester @Op\r\n")
        .unwrap();
    expect(&mut reader, "PRIVMSG Bot :XDCC SEND #7");
    // the request is out (the bot is sending); then an op's announcement
    // sends us to a channel that admits only registered nicks
    out.write_all(b":Op!u@h PRIVMSG #packs :Please join #packs-chat too\r\n")
        .unwrap();
    expect(&mut reader, "JOIN #packs-chat");
    out.write_all(b":srv 477 tester #packs-chat :Cannot join channel (+R)\r\n")
        .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    finish(cmds, &[1]);
    for e in rx.try_iter() {
        match e {
            Event::Account { update, .. } => {
                panic!("asked for a nick nobody waits for: {update:?}")
            }
            Event::Status {
                status: Status::NeedsAccount(c),
                ..
            } => panic!("download stopped for {c}"),
            _ => {}
        }
    }
}
