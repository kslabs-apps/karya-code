"""Two real `karya-connected`, here and on another computer, with this script as both apps. Everything that is
sent is made up. Nothing is stored: keys and tokens are in this script's memory only.

    python3 tests/two_computers.py <program here> <address of this computer> <ssh host> <program there>

With `-` as the host both run here, over 127.0.0.1 or another address of this computer. The program there is
only started and fed through SSH; it connects to this computer. It ends with its input.
"""
import json, queue, signal, subprocess, sys, threading, time

HERE, ADDRESS, HOST, THERE = sys.argv[1:5]


class Side:
    def __init__(self, name, command, listen=None, key=None, computers=()):
        self.name, self.said = name, queue.Queue()
        self.process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8", bufsize=1)
        threading.Thread(target=self.listen, daemon=True).start()
        start = {"do": "start", "protocol": 1, "name": name, "computers": list(computers)}
        if listen:
            start["listen"] = listen
        if key:
            start["key"] = key
        self.tell(start)
        ready = self.until("ready")
        self.key, self.secret, self.at = ready["key"], key or ready["new_key"], ready.get("listens")

    def listen(self):
        for line in self.process.stdout:
            self.said.put(json.loads(line))
        self.said.put({"is": "ended"})

    def tell(self, what):
        self.process.stdin.write(json.dumps(what) + "\n")
        self.process.stdin.flush()

    def until(self, *kinds, seconds=40):
        end = time.monotonic() + seconds
        while True:
            said = self.said.get(timeout=max(0.01, end - time.monotonic()))
            if said["is"] in kinds:
                return said
            if said["is"] in ("ended", "failed"):
                raise AssertionError(f"{self.name}: {said}")

    def send(self, to, number, text):
        self.tell({"do": "send", "to": to, "number": number, "message": {"say": "live", "thread": "made-up", "turn": "one", "from": number, "text": text}})

    def end(self):
        self.process.stdin.close()
        self.process.wait(timeout=20)


def here(**more):
    return Side("Here", [HERE], **more)


def there(**more):
    return Side("There", [THERE] if HOST == "-" else ["ssh", "-T", "-o", "BatchMode=yes", HOST, THERE], **more)


def passed(what):
    print(f"PASS  {what}", flush=True)


def both_connected(a, b):
    assert a.until("connected")["key"] == b.key and b.until("connected")["key"] == a.key


a, b = here(listen=f"{ADDRESS}:0"), there()
passed(f"both run, this one listens at port {a.at.rsplit(':', 1)[1]}")

a.tell({"do": "open-pairing"})
pin = a.until("pairing-open")["pin"]
wrong = f"{(int(pin) + 1) % 1000000:06}"
b.tell({"do": "join-pairing", "address": a.at, "pin": wrong})
for side in (a, b):
    said = side.until("pairing-failed")
    assert (said["why"], said["open"]) == ("wrong-pin", True), said
passed("a wrong PIN is refused on both")

b.tell({"do": "join-pairing", "address": a.at, "pin": pin})
one, two = a.until("agree"), b.until("agree")
assert one["signs"] == two["signs"] and (one["name"], two["name"]) == ("There", "Here"), (one, two)
for side in (a, b):
    side.tell({"do": "agreed", "number": (one if side is a else two)["number"], "yes": True})
of_b, of_a = a.until("paired")["computer"], b.until("paired")["computer"]
both_connected(a, b)
passed("paired with the right PIN, the same signs on both, connected")

texts = [f"बनावटी {n} " + "x" * (n * 37 % 5000) for n in range(300)]
for n, text in enumerate(texts):
    a.send(b.key, n, text)
    b.send(a.key, n, text[::-1])
for side, want in ((b, texts), (a, [t[::-1] for t in texts])):
    for n, text in enumerate(want):
        got = side.until("got")["message"]
        assert (got["from"], got["text"]) == (n, text), n
passed("300 messages in each direction at once, all there, in order, Hindi too")

times = []
for n in range(50):
    begun = time.monotonic()
    a.send(b.key, n, "ping")
    b.until("got")
    b.send(a.key, n, "pong")
    a.until("got")
    times.append((time.monotonic() - begun) * 1000)
times.sort()
print(f"      there and back: median {times[25]:.1f} ms, slowest {times[-1]:.1f} ms (through this script" + (")" if HOST == "-" else " and SSH)"))

big = "y" * 7_500_000
begun = time.monotonic()
a.send(b.key, 1, big)
assert b.until("got", seconds=120)["message"]["text"] == big
print(f"      7.5 MB in one message: {time.monotonic() - begun:.2f} s")
passed("a message of 7.5 MB")

time.sleep(50)
a.send(b.key, 2, "after the silence")
assert b.until("got", "disconnected")["is"] == "got"
passed("still connected after 50 s without a word")

b.end()
assert a.until("disconnected")["why"] == "lost"
b = there(key=b.secret, computers=[of_a])
both_connected(a, b)
passed("the other one starts again and is known")

address, secret = a.at, a.secret
a.process.kill()
assert b.until("disconnected")["why"] == "lost"
a = here(listen=address, key=secret, computers=[of_b])
both_connected(a, b)
passed("this one is killed, starts again, and the other one comes back by itself")

a.process.send_signal(signal.SIGSTOP)
begun = time.monotonic()
assert b.until("disconnected", seconds=90)["why"] == "lost"
gone = time.monotonic() - begun
a.process.send_signal(signal.SIGCONT)
both_connected(a, b)
passed(f"this one falls silent as in sleep: noticed after {gone:.0f} s, connected again when it wakes")

a.tell({"do": "revoke", "key": b.key})
assert a.until("disconnected")["why"] == "revoked"
why = [b.until("disconnected")["why"], b.until("disconnected")["why"]]
assert why == ["lost", "revoked"], why
a.send(b.key, 3, "nobody")
assert a.until("not-sent", "sent")["is"] == "not-sent"
passed("revoked: out at once, told so, and not let in again")

a.end()
b.end()
passed("both end with their input")
