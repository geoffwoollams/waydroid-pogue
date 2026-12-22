#!/usr/bin/env python3
"""Let our stand-in Play services (agent/gms) report Google's certificate.

usage: trust-gms.py <services.jar in> <services.jar out> <certificate.der>

LineageOS already lets microG do this. ComputerEngine.isMicrogSigned() in services.jar requires:
the package is com.google.android.gms or com.android.vending, it is signed with microG's key, and
the certificate it asks to report is Google's. This puts our certificate in the place of microG's
and changes nothing else, so no other app can do it, whatever it asks for.

services.jar is compiled ahead of time, and Android checks that code against the dex files'
CRC-32. A new CRC would mean recompiling services.jar and the 12 jars that build on it, or a much
slower boot. Nothing compiled holds the certificate, so instead the edit keeps every size,
offset and CRC the same: the certificates are equally long, and the header's 20-byte signature
field (a SHA-1 naming the file, which Android never checks) is chosen to bring the CRC-32 back to
what it was. The header's Adler-32 is made right for the new contents.
"""
import random
import struct
import sys
import zipfile
import zlib

# microG's certificate as it stands in the dex: how it starts, and its length in hex digits.
MICROG = (b"308202ed308201d5a003020102020426ffa009300d06092a864886f70d01010b05003027310b30090603550406"
          b"1302444531183016060355040a130f4e4f47415050532050726f6a656374")
LENGTH = 1506
ADLER, SIGNATURE, SIGNATURE_END = 8, 12, 32


def swap_certificate(dex, cert):
    at = dex.find(MICROG)
    if dex.find(MICROG, at + 1) >= 0 or dex[at + LENGTH] != 0:
        sys.exit("trust-gms: microG's certificate is not as expected in services.jar")
    new = cert.hex().encode()
    if len(new) != LENGTH:
        sys.exit(f"trust-gms: the certificate is {len(cert)} bytes, not {LENGTH // 2} (see agent/build.sh)")
    # Strings in a dex are sorted: ours must sort between its neighbours. Each is preceded by its
    # length (one byte for the short one before; two for ours and the certificate after).
    before = dex[dex.rfind(b"\0", 0, at - 3) + 2:at - 3]
    after = dex[at + LENGTH + 3:at + 2 * LENGTH]
    if not before < new < after:
        sys.exit("trust-gms: the certificate would be out of order among services.jar's strings")
    dex[at:at + LENGTH] = new


def keep_crc(dex, crc):
    """Set the header's checksum and signature so that crc32(dex) == crc."""
    size = len(dex)
    dex[ADLER:SIGNATURE_END] = bytes(24)
    base = zlib.crc32(dex)
    tail = bytes(size - SIGNATURE_END)
    zero = zlib.crc32(bytes(24) + tail)
    # CRC-32 is linear: what flipping a bit in these 24 bytes does to it doesn't depend on the rest.
    effect = [zlib.crc32((1 << b).to_bytes(24, "little") + tail) ^ zero for b in range(192)]

    def solve(positions):
        """(pivots: top CRC bit -> (value, bits), null: sets of bits that leave the CRC alone)"""
        pivots, null = {}, []
        for p in positions:
            value, bits = effect[p], 1 << p
            while value:
                top = value.bit_length()
                if top not in pivots:
                    pivots[top] = (value, bits)
                    break
                value ^= pivots[top][0]
                bits ^= pivots[top][1]
            else:
                null.append(bits)
        return pivots, null

    def adler_part(bits):
        b = bits.to_bytes(24, "little")
        return sum(b), sum((size - ADLER - i) * v for i, v in enumerate(b))

    rng = random.Random(0)  # the same input gives the same file

    def pick(null):
        bits = 0
        for n in null:
            if rng.getrandbits(1):
                bits ^= n
        return bits

    # The signature in two halves: changing either by a "null" set never moves the CRC.
    pivots, null_left = solve(range(32, 112))
    _, null_right = solve(range(112, 192))
    rest = zlib.adler32(dex[SIGNATURE:])  # with the signature still zero
    while True:
        # Settle on an Adler-32 that some signature gives, and right the CRC for it...
        a1, a2 = adler_part(rng.getrandbits(160) << 32)
        adler = ((rest >> 16) + a2) % 65521 << 16 | ((rest & 0xFFFF) + a1) % 65521
        want, start = base ^ crc, 0
        for b in range(32):
            if adler >> b & 1:
                want ^= effect[b]
        while want:
            value, bits = pivots[want.bit_length()]
            want ^= value
            start ^= bits
        # ...then find a left and a right half that together give that Adler-32.
        seen = {}
        for _ in range(1 << 14):
            half = start ^ pick(null_left)
            p1, p2 = adler_part(half)
            seen[p1 % 65521, p2 % 65521] = half
        for _ in range(1 << 14):
            half = pick(null_right)
            p1, p2 = adler_part(half)
            other = seen.get(((a1 - p1) % 65521, (a2 - p2) % 65521))
            if other is not None:
                dex[ADLER:SIGNATURE_END] = (adler | other | half).to_bytes(24, "little")
                return


def main(src, dst, cert_path):
    cert = open(cert_path, "rb").read()
    jar = bytearray(open(src, "rb").read())
    for entry in zipfile.ZipFile(src).infolist():
        name_len, extra_len = struct.unpack_from("<HH", jar, entry.header_offset + 26)
        start = entry.header_offset + 30 + name_len + extra_len
        dex = jar[start:start + entry.file_size]
        if entry.compress_type != zipfile.ZIP_STORED or MICROG not in dex:
            continue
        swap_certificate(dex, cert)
        keep_crc(dex, entry.CRC)
        if zlib.crc32(dex) != entry.CRC or zlib.adler32(dex[SIGNATURE:]) != struct.unpack_from("<I", dex, ADLER)[0]:
            sys.exit("trust-gms: the checksums came out wrong")
        jar[start:start + entry.file_size] = dex
        open(dst, "wb").write(jar)
        return
    sys.exit("trust-gms: microG's certificate is not in services.jar")


if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.exit(__doc__.split("\n\n")[1])
    main(*sys.argv[1:])
