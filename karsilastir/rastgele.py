"""Rastgele komutlardan programlar kurar, QEMU ile bu işlemcinin sonuçlarını karşılaştırır.

    python karsilastir/rastgele.py [program sayısı] [tohum]

Programlar kısa bloklardan oluşur. Her blok yazmaçları ilginç değerlerle doldurur, rastgele komutları çalıştırır ve bütün
yazmaçları (kayan nokta bayrakları dahil) bir yere yazar. Sonunda bu döküm karşılaştırılır. `qemu-riscv64` gerekir.
"""

import os
import random
import struct
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

KOK = Path(__file__).resolve().parent.parent
KIRMIK = KOK / "target" / "release" / ("kirmik.exe" if os.name == "nt" else "kirmik")

TABAN = 0x8000_0000
VERI = 0x8020_0000
DOKUM = 0x8030_0000
BLOK, KOMUT = 40, 120
SATIR = 65 * 8

# Bu yazmaçlar verinin ortasını gösterir, komutlar bunları değiştirmez.
GOSTEREN = (2, 8, 31)
SERBEST = [r for r in range(32) if r not in GOSTEREN]
GECICI = 30

TAM = [0, 1, 2, 3, 7, 31, 32, 63, 64, 0x7F, 0x80, 0xFF, 0x7FFF, 0x8000, 0xFFFF, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF, 1 << 32,
       (1 << 63) - 1, 1 << 63, (1 << 64) - 1, (1 << 64) - 2, 0xFFFF_FFFF_8000_0000, 0x5555_5555_5555_5555, 0xAAAA_AAAA_AAAA_AAAA]
KUTU = 0xFFFF_FFFF << 32


def r_(op, f3, f7, rd, rs1, rs2):
    return f7 << 25 | rs2 << 20 | rs1 << 15 | f3 << 12 | rd << 7 | op


def i_(op, f3, rd, rs1, imm):
    return (imm & 0xFFF) << 20 | rs1 << 15 | f3 << 12 | rd << 7 | op


def s_(op, f3, rs1, rs2, imm):
    return (imm >> 5 & 0x7F) << 25 | rs2 << 20 | rs1 << 15 | f3 << 12 | (imm & 31) << 7 | op


def b_(f3, rs1, rs2, imm):
    return (imm >> 12 & 1) << 31 | (imm >> 5 & 63) << 25 | rs2 << 20 | rs1 << 15 | f3 << 12 | (imm >> 1 & 15) << 8 | (imm >> 11 & 1) << 7 | 0x63


def j_(rd, imm):
    return (imm >> 20 & 1) << 31 | (imm >> 1 & 0x3FF) << 21 | (imm >> 11 & 1) << 20 | (imm >> 12 & 0xFF) << 12 | rd << 7 | 0x6F


def adres(rd, hedef, yer):
    """auipc + addi"""
    fark = hedef - yer
    ust = (fark + 0x800) >> 12
    return [(ust & 0xFFFFF) << 12 | rd << 7 | 0x17, i_(0x13, 0, rd, rd, fark - (ust << 12))]


class Uretec:
    def __init__(self, tohum):
        self.z = random.Random(tohum)

    def tam(self):
        z = self.z
        secim = z.random()
        if secim < 0.5:
            return z.choice(TAM)
        if secim < 0.7:
            return z.getrandbits(z.randint(1, 64))
        return (z.choice(TAM) + z.randint(-3, 3)) & (1 << 64) - 1

    def kayan(self):
        z = self.z
        e, m = z.choice([(8, 23), (11, 52)])
        ust, orta = (1 << e) - 1, (1 << e - 1) - 1
        us = z.choice([0, ust, 1, ust - 1, orta, orta, orta + z.randint(-4, 4), orta + z.randint(-m, m), z.randint(0, ust)])
        kesir = z.choice([0, (1 << m) - 1, 1 << z.randrange(m), 1 << m - 1, z.randint(0, 7), z.getrandbits(m)])
        sayi = z.getrandbits(1) << e + m | us << m | kesir
        # Arada bir kutulanmamış dar sayı da gelsin.
        return sayi | KUTU if e == 8 and z.random() < 0.95 else sayi

    def yuvarla(self):
        return self.z.choice([0, 1, 2, 3, 4, 7, 7, 7])

    def komut(self):
        """Bir ya da birkaç komut, (değer, bayt) ikilileri."""
        z = self.z
        rd, a, b = z.choice(SERBEST), z.randrange(32), z.randrange(32)
        if b in GOSTEREN and z.random() < 0.9:
            b = z.choice(SERBEST)
        tur = z.random()
        if tur < 0.14:
            f3, f7 = z.choice([(k, 0) for k in range(8)] + [(0, 32), (5, 32)] + [(k, 1) for k in range(8)])
            return [(r_(0x33, f3, f7, rd, a, b), 4)]
        if tur < 0.24:
            f3, f7 = z.choice([(0, 0), (1, 0), (5, 0), (0, 32), (5, 32), (0, 1), (4, 1), (5, 1), (6, 1), (7, 1)])
            return [(r_(0x3B, f3, f7, rd, a, b), 4)]
        if tur < 0.34:
            f3 = z.randrange(8)
            sayi = z.choice([z.getrandbits(12), 0, -1, 2047, -2048])
            if f3 in (1, 5):
                sayi = z.randrange(64) | (z.choice([0, 0x400]) if f3 == 5 else 0)
            return [(i_(0x13, f3, rd, a, sayi), 4)]
        if tur < 0.38:
            f3 = z.choice([0, 1, 5])
            sayi = z.getrandbits(12) if f3 == 0 else z.randrange(32) | (z.choice([0, 0x400]) if f3 == 5 else 0)
            return [(i_(0x1B, f3, rd, a, sayi), 4)]
        if tur < 0.40:
            return [(z.getrandbits(20) << 12 | rd << 7 | z.choice([0x37, 0x17]), 4)]
        if tur < 0.47:
            return [(i_(0x03, z.randrange(7), rd, z.choice(GOSTEREN), z.randint(-1000, 1000)), 4)]
        if tur < 0.53:
            return [(s_(0x23, z.randrange(4), z.choice(GOSTEREN), b, z.randint(-1000, 1000)), 4)]
        if tur < 0.59:
            f3, yer = z.choice([2, 3]), z.randint(-1000, 1000)
            if z.random() < 0.6:
                return [(i_(0x07, f3, a, z.choice(GOSTEREN), yer), 4)]
            return [(s_(0x27, f3, z.choice(GOSTEREN), b, yer), 4)]
        if tur < 0.64:
            return self.atomik(rd, b)
        if tur < 0.66:
            # fflags, frm, fcsr: geçersiz yuvarlama kipi yazılmaz.
            csr, f3 = z.choice([(1, 1), (1, 2), (1, 3), (1, 5), (1, 6), (1, 7), (2, 5), (3, 5), (3, 2)])
            kaynak = z.randrange(5) if csr == 2 else 0 if (csr, f3) == (3, 2) else z.randrange(32)
            return [(csr << 20 | kaynak << 15 | f3 << 12 | rd << 7 | 0x73, 4)]
        if tur < 0.86:
            return [(self.kayan_komut(rd, a, b), 4)]
        while (kisa := self.kisa()) is None:
            pass
        return [(kisa, 2)]

    def atomik(self, rd, b):
        z = self.z
        f3 = z.choice([2, 3])
        kur = (i_(0x13, 0, GECICI, 31, z.randrange(-1024, 1024, 8)), 4)
        rd = rd if rd != GECICI else 0
        sira = z.randrange(4)
        if z.random() < 0.25:
            ayir = (r_(0x2F, f3, 0x02 << 2 | sira, rd, GECICI, 0), 4)
            yaz = (r_(0x2F, f3, 0x03 << 2 | sira, z.choice(SERBEST[:20]), GECICI, b), 4)
            return [kur, ayir, yaz, yaz] if z.random() < 0.3 else [kur, ayir, yaz]
        islem = z.choice([0x01, 0x00, 0x04, 0x0C, 0x08, 0x10, 0x14, 0x18, 0x1C])
        return [kur, (r_(0x2F, f3, islem << 2 | sira, rd, GECICI, b), 4)]

    def kayan_komut(self, rd, a, b):
        z = self.z
        genis, kip, fd = z.getrandbits(1), self.yuvarla(), z.randrange(32)
        tur = z.randrange(15)
        if tur < 4:
            return z.randrange(32) << 27 | r_(z.choice([0x43, 0x47, 0x4B, 0x4F]), kip, genis, fd, a, b)
        if tur < 9:
            islem = z.choice([0, 1, 2, 3, 3, 0x0B, 0x0B])
            return r_(0x53, kip, islem << 2 | genis, fd, a, 0 if islem == 0x0B else b)
        if tur == 9:
            return r_(0x53, z.randrange(3), 0x04 << 2 | genis, fd, a, b)
        if tur == 10:
            return r_(0x53, z.randrange(2), 0x05 << 2 | genis, fd, a, b)
        if tur == 11:
            return r_(0x53, z.randrange(3), 0x14 << 2 | genis, rd, a, b)
        if tur == 12:
            return r_(0x53, kip, 0x18 << 2 | genis, rd, a, z.randrange(4))
        if tur == 13:
            return r_(0x53, kip, 0x1A << 2 | genis, fd, a, z.randrange(4))
        return z.choice([
            r_(0x53, kip, 0x08 << 2 | genis, fd, a, 1 - genis),
            r_(0x53, z.randrange(2), 0x1C << 2 | genis, rd, a, 0),
            r_(0x53, 0, 0x1E << 2 | genis, fd, a, 0),
        ])

    def kisa(self):
        """16 bitlik rastgele komut. Dallanan, gösterge bozan ya da ayrılmış olan alınmaz."""
        k = self.z.getrandbits(16)
        ceyrek, ust, rd, rs2 = k & 3, k >> 13, k >> 7 & 31, k >> 2 & 31
        dar_ust, dar_alt = (k >> 7 & 7) + 8, (k >> 2 & 7) + 8
        sayi = k >> 7 & 32 | rs2
        if ceyrek == 0:
            if ust == 0:
                return k if k >> 5 & 0xFF and dar_alt not in GOSTEREN else None
            if ust == 4 or dar_ust != 8:
                return None
            return None if ust in (2, 3) and dar_alt in GOSTEREN else k
        if ceyrek == 1:
            if ust == 4:
                return None if dar_ust in GOSTEREN or (k >> 10 & 7) == 7 and k >> 6 & 1 else k
            if ust > 4 or rd in GOSTEREN or ust == 1 and rd == 0 or ust == 3 and sayi == 0:
                return None
            return k
        if ceyrek == 2:
            if ust in (0, 2, 3) and (rd in GOSTEREN or ust and rd == 0):
                return None
            if ust == 4 and (rs2 == 0 or rd in GOSTEREN):
                return None
            return k
        return None

    def blok(self, yer, sira):
        """Tek bloğun kodu ve verisi."""
        z = self.z
        deger = [self.tam() for _ in range(32)] + [self.kayan() for _ in range(32)]
        kod = []

        def ekle(*komutlar):
            kod.extend((k, 4) for k in komutlar)

        veri = VERI + 4096 * sira
        # Kayan yazmaçlar ve tam yazmaçlar verinin başından dolar, veri tablosu 2048 bayt sonrasını ortalar.
        ekle(*adres(31, veri + 2048, yer))
        ekle(*(i_(0x07, 3, r, 31, -2048 + 256 + 8 * r) for r in range(32)))
        ekle(i_(0x73, 5, 0, z.randrange(5), 2), i_(0x73, 5, 0, 0, 1))
        ekle(*(i_(0x03, 3, r, 31, -2048 + 8 * r) for r in range(1, 31) if r not in GOSTEREN))
        ekle(i_(0x13, 0, 2, 31, 0), i_(0x13, 0, 8, 31, 0))

        # Dallanmalar sondan başa kurulur, atladıkları parçaların boyu böylece bellidir.
        parcalar = [self.komut() for _ in range(KOMUT)]
        for n in reversed(range(KOMUT - 4)):
            if z.random() < 0.08:
                atla = 4 + sum(boy for p in parcalar[n : n + z.randint(1, 3)] for _, boy in p)
                if z.random() < 0.7:
                    dal = b_(z.choice([0, 1, 4, 5, 6, 7]), z.randrange(32), z.randrange(32), atla)
                else:
                    dal = j_(z.choice(SERBEST), atla)
                parcalar[n].insert(0, (dal, 4))
        kod += [komut for parca in parcalar for komut in parca]

        yer += sum(boy for _, boy in kod)
        # Döküm: x1..x30, f0..f31, fcsr. x31 veriyi göstermeyi bırakır.
        son = [*adres(31, DOKUM + SATIR * sira, yer)]
        son += [s_(0x23, 3, 31, r, 8 * r) for r in range(1, 31)]
        son += [s_(0x27, 3, 31, r, 256 + 8 * r) for r in range(32)]
        son += [0x003 << 20 | 2 << 12 | 1 << 7 | 0x73, s_(0x23, 3, 31, 1, 512)]
        ekle(*son)
        ham = b"".join(k.to_bytes(boy, "little") for k, boy in kod)
        ortak = [self.kayan() if z.random() < 0.6 else self.tam() for _ in range(448)]
        return ham, struct.pack("<512Q", *deger, *ortak)

    def program(self):
        kod, veri = b"", b""
        for sira in range(BLOK):
            parca, dolu = self.blok(TABAN + 0x1000 + len(kod), sira)
            kod += parca
            veri += dolu
        # write(1, DOKUM, boy), exit(0)
        def yukle(rd, deger):
            return [((deger + 0x800) >> 12 & 0xFFFFF) << 12 | rd << 7 | 0x37, i_(0x1B, 0, rd, rd, deger & 0xFFF)]

        son = [i_(0x13, 0, 10, 0, 1), *adres(11, DOKUM, TABAN + 0x1000 + len(kod) + 4), *yukle(12, SATIR * BLOK)]
        son += [i_(0x13, 0, 17, 0, 64), 0x73, i_(0x13, 0, 10, 0, 0), i_(0x13, 0, 17, 0, 93), 0x73]
        kod += b"".join(k.to_bytes(4, "little") for k in son)
        return elf(kod, veri)


def elf(kod, veri):
    baslik = b"\x7fELF\x02\x01\x01".ljust(16, b"\0")
    baslik += struct.pack("<HHIQQQIHHHHHH", 2, 243, 1, TABAN + 0x1000, 64, 0, 5, 64, 56, 3, 0, 0, 0)
    kod_yeri, veri_yeri = 0x1000, 0x1000 + (len(kod) + 0xFFF & ~0xFFF)
    parcalar = [(5, kod_yeri, TABAN + 0x1000, len(kod), len(kod)), (6, veri_yeri, VERI, len(veri), len(veri)), (6, veri_yeri, DOKUM, 0, SATIR * BLOK)]
    for izin, yer, adres_, dosyada, bellekte in parcalar:
        baslik += struct.pack("<IIQQQQQQ", 1, izin, yer, adres_, adres_, dosyada, bellekte, 0x1000)
    return baslik.ljust(kod_yeri, b"\0") + kod.ljust(veri_yeri - kod_yeri, b"\0") + veri


def fark(bizim, onlarin):
    ad = [f"x{n}" for n in range(32)] + [f"f{n}" for n in range(32)] + ["fcsr"]
    for sira in range(0, min(len(bizim), len(onlarin)), 8):
        a, b = bizim[sira : sira + 8], onlarin[sira : sira + 8]
        if a != b:
            blok, yer = divmod(sira // 8, 65)
            return f"blok {blok}, {ad[yer]}: {int.from_bytes(a, 'little'):#018x}, QEMU {int.from_bytes(b, 'little'):#018x}"
    return f"döküm boyu {len(bizim)}, QEMU {len(onlarin)}"


def dene(tohum, klasor):
    yol = Path(klasor) / f"{tohum}.elf"
    yol.write_bytes(Uretec(tohum).program())
    yol.chmod(0o755)
    bizim = subprocess.run([KIRMIK, "kos", yol], capture_output=True)
    if os.environ.get("QEMU") == "yok":
        yol.unlink()
        return None if len(bizim.stdout) == SATIR * BLOK else f"tohum {tohum}: {bizim.stderr.decode('utf8')}"
    onlarin = subprocess.run(["qemu-riscv64", yol], capture_output=True)
    yol.unlink()
    if bizim.stdout == onlarin.stdout and bizim.stdout:
        return None
    return f"tohum {tohum}: {fark(bizim.stdout, onlarin.stdout)} {bizim.stderr.decode('utf8')}{onlarin.stderr.decode('utf8')}"


def main():
    adet = int(sys.argv[1]) if len(sys.argv) > 1 else 200
    tohum = int(sys.argv[2]) if len(sys.argv) > 2 else 1
    farkli = 0
    with tempfile.TemporaryDirectory() as klasor, ThreadPoolExecutor(os.cpu_count()) as havuz:
        for sonuc in havuz.map(lambda n: dene(tohum * 1_000_000 + n, klasor), range(adet)):
            if sonuc:
                farkli += 1
                if farkli <= 10:
                    print(sonuc)
    print(f"{adet} program, {adet * BLOK * KOMUT} rastgele komut, {farkli} programda fark")
    return 1 if farkli else 0


if __name__ == "__main__":
    sys.exit(main())
