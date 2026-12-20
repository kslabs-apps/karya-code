//! How a link ends.

use std::net::TcpListener;

use super::*;
use crate::tls::{Own, Purpose};

const SOON: Duration = Duration::from_secs(5);

struct Nobody;

impl Hears for Nobody {
    fn got(&self, _: Message) {}
    fn sent(&self, _: u64, _: bool) {}
}

/// A session from both ends.
fn session() -> (Session, Session) {
    let own = || Own::read(&Own::generate()).unwrap();
    let (a, b) = (own(), own());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let out = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let inside = listener.accept().unwrap().0;
    thread::scope(|s| {
        let one = s.spawn(|| Session::accept(inside, a.listening(Arc::new(|_| true)), SOON).unwrap());
        let two = Session::connect(out, &b, Purpose::Link, Arc::new(|_| true), SOON).unwrap();
        (one.join().unwrap(), two)
    })
}

/// Runs it; what it said at its end, with [`Link::end`] called once more from there.
fn run(session: Session) -> Receiver<Trouble> {
    let (told, why) = channel();
    let ready = Ready::new(session).unwrap();
    let link = ready.link();
    thread::spawn(move || {
        ready.run(Beat { every: Duration::from_millis(100), gone: Duration::from_secs(60) }, &Nobody, |why| {
            link.end(Trouble::Lost);
            let _ = told.send(why);
        });
    });
    why
}

#[test]
fn nothing_is_locked_when_the_end_is_told() {
    let (one, two) = session();
    let why = run(one);
    drop(two);
    assert_eq!(why.recv_timeout(SOON), Ok(Trouble::Lost));
}

#[test]
fn what_comes_after_the_goodbye_is_not_waited_for() {
    for garbage in [0, 1, 20_000, 200_000] {
        let (one, two) = session();
        let why = run(one);
        let (mut connection, mut socket, _) = two.into_parts();
        connection.send_close_notify();
        let mut bytes = Vec::new();
        while connection.wants_write() {
            connection.write_tls(&mut bytes).unwrap();
        }
        bytes.resize(bytes.len() + garbage, 0);
        let _ = socket.write_all(&bytes);
        assert_eq!(why.recv_timeout(SOON), Ok(Trouble::Lost), "{garbage}");
    }
}
