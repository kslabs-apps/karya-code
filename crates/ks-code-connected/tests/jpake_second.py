"""A second, slow J-PAKE over ristretto255, written from RFC 8235, 8236 and 9496 and from the differences
that src/jpake.rs names, not from its code. It prints fixed values that src/jpake_test.rs compares with.
Only the standard library. Never for anything but tests: nothing here is constant in time.

    python3 tests/jpake_second.py > tests/jpake_values.json
"""
import hashlib, hmac, json

P = 2**255 - 19
L = 2**252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, P - 2, P) % P
SQRT_M1 = pow(2, (P - 1) // 4, P)


def neg(x):
    return x % P & 1


def absolute(x):
    return P - x % P if neg(x) else x % P


def sqrt_ratio(u, v):  # RFC 9496, 4.2
    r = u * pow(v, 3, P) * pow(u * pow(v, 7, P), (P - 5) // 8, P) % P
    check = v * r * r % P
    correct, flipped, flipped_i = check == u % P, check == -u % P, check == -u * SQRT_M1 % P
    if flipped or flipped_i:
        r = r * SQRT_M1 % P
    return correct or flipped, absolute(r)


INVSQRT_A_MINUS_D = sqrt_ratio(1, -1 - D)[1]


def add(p, q):  # the plain formulas of the curve, with one division
    (x1, y1), (x2, y2) = p, q
    t = D * x1 * x2 * y1 * y2 % P
    return ((x1 * y2 + y1 * x2) * pow(1 + t, P - 2, P) % P, (y1 * y2 + x1 * x2) * pow(1 - t, P - 2, P) % P)


def mul(n, p):
    out = (0, 1)
    for bit in bin(n % L)[2:]:
        out = add(out, out)
        if bit == "1":
            out = add(out, p)
    return out


def minus(p):
    return (-p[0] % P, p[1])


def encode(p):  # RFC 9496, 4.3.2
    x0, y0, z0, t0 = p[0], p[1], 1, p[0] * p[1] % P
    u1, u2 = (z0 + y0) * (z0 - y0) % P, x0 * y0 % P
    inv = sqrt_ratio(1, u1 * u2 * u2)[1]
    d1, d2 = inv * u1 % P, inv * u2 % P
    z_inv = d1 * d2 * t0 % P
    if neg(t0 * z_inv):
        x, y, den = y0 * SQRT_M1 % P, x0 * SQRT_M1 % P, d1 * INVSQRT_A_MINUS_D % P
    else:
        x, y, den = x0, y0, d2
    if neg(x * z_inv):
        y = -y % P
    return absolute(den * (z0 - y)).to_bytes(32, "little")


GY = 4 * pow(5, P - 2, P) % P
G = (sqrt_ratio(GY * GY - 1, D * GY * GY + 1)[1], GY)
LABEL = b"karya-connected jpake 1"


def joined(*parts):
    return b"".join(len(p).to_bytes(4, "big") + p for p in parts)


def number(*parts):
    return int.from_bytes(hashlib.sha512(joined(*parts)).digest(), "little") % L


class Side:
    def __init__(self, pin, me, other, session, seed):
        self.me, self.other, self.session, self.seed, self.n = me, other, session, seed, 0
        self.s = number(LABEL, b"pin", pin)
        self.x1, self.x2 = self.draw(), self.draw()
        self.g = [mul(self.x1, G), mul(self.x2, G)]
        self.round1 = [encode(self.g[0]), encode(self.g[1]), self.prove(G, self.x1), self.prove(G, self.x2)]

    def draw(self):
        self.n += 1
        return int.from_bytes(hashlib.sha512(self.seed + bytes([self.n])).digest(), "little") % L

    def prove(self, base, x):
        v = self.draw()
        big_v = encode(mul(v, base))
        c = number(encode(base), big_v, encode(mul(x, base)), self.me, LABEL, self.session)
        return big_v, ((v - x * c) % L).to_bytes(32, "little")

    def second(self, g3, g4):
        self.their = [g3, g4]
        self.base = add(add(self.g[0], g3), g4)
        self.a = mul(self.x2 * self.s, self.base)
        self.round2 = [encode(self.a), self.prove(self.base, self.x2 * self.s % L)]

    def confirm(self, b):
        k = encode(mul(self.x2, add(b, minus(mul(self.x2 * self.s, self.their[1])))))
        prk = hmac.new(LABEL, k, "sha256").digest()
        key = hmac.new(prk, b"JPAKE_KC\x01", "sha256").digest()
        points = [encode(p) for p in self.g + self.their + [self.a, b]]
        return hmac.new(key, joined(b"KC_1_U", self.me, self.other, *points, self.session), "sha256").digest()


def proof(p):
    return {"v": p[0].hex(), "r": p[1].hex()}


def first(side):
    g1, g2, p1, p2 = side.round1
    return {"g1": g1.hex(), "g2": g2.hex(), "p1": proof(p1), "p2": proof(p2)}


def second(side):
    return {"a": side.round2[0].hex(), "p": proof(side.round2[1])}


# The first of RFC 9496, A.1, so that a wrong group cannot hide.
assert encode(G).hex() == "e2f2ae0a6abc4e71a884a961c500515f58e30b6aa582dd8db6a65945e08d2d76"

out = []
for n, pin in enumerate([b"471147", b"000000", b"999999"]):
    session = hashlib.sha256(b"session" + bytes([n])).digest()
    a = Side(pin, b"listens" + bytes([1]) * 32, b"connects" + bytes([2]) * 32, session, b"a" + bytes([n]))
    b = Side(pin, b"connects" + bytes([2]) * 32, b"listens" + bytes([1]) * 32, session, b"b" + bytes([n]))
    a.second(*b.g)
    b.second(*a.g)
    out.append({"pin": pin.decode(), "session": session.hex(),
                "listens": {"one": first(a), "two": second(a), "confirms": a.confirm(b.a).hex()},
                "connects": {"one": first(b), "two": second(b), "confirms": b.confirm(a.a).hex()}})
print(json.dumps(out, indent=1))
