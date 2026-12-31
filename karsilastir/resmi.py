"""RISC-V'in resmî komut sınamalarını (riscv-tests) derleyip çalıştırır.

    uv run --with ziglang karsilastir/resmi.py <riscv-tests klasörü>

Her sınama iki kere derlenir: `p` M kipinde çevirisiz, `v` kendi küçük çekirdeğiyle sanal bellekte çalışır.
"""

import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

KOK = Path(__file__).resolve().parent.parent
KUMELER = ["rv64ui", "rv64uc", "rv64um", "rv64ua", "rv64uf", "rv64ud", "rv64si", "rv64mi"]
ZIG = [sys.executable, "-m", "ziglang", "cc", "-target", "riscv64-freestanding-none", "-mcpu=generic_rv64+m+a+f+d+c+zicsr+zifencei"]

BASLIK = """#include <stddef.h>
void *memcpy(void *, const void *, size_t);
void *memset(void *, int, size_t);
size_t strlen(const char *);
int strcmp(const char *, const char *);
char *strcpy(char *, const char *);
"""


def derle(kaynak: Path, ortam: str, cikti: Path) -> str:
    isa, env = kaynak.parent.parent, kaynak.parent.parent.parent / "env"
    komut = [*ZIG, "-mcmodel=medany", "-static", "-nostdlib", "-fvisibility=hidden", "-Wno-everything", "-fno-sanitize=all"]
    komut += [f"-I{env / ortam}", f"-I{isa / 'macros' / 'scalar'}", f"-T{env / 'p' / 'link.ld'}", "-Wl,--build-id=none"]
    kaynaklar = [str(kaynak)]
    if ortam == "v":
        komut += [f"-I{cikti.parent / 'baslik'}", "-DENTROPY=0x1234567", "-std=gnu99", "-O2", "-fno-builtin"]
        kaynaklar += [str(env / "v" / ad) for ad in ("entry.S", "string.c", "vm.c")]
    sonuc = subprocess.run([*komut, *kaynaklar, "-o", str(cikti)], capture_output=True, text=True, encoding="utf8", errors="replace")
    return "" if sonuc.returncode == 0 else sonuc.stderr


def main() -> int:
    isa = Path(sys.argv[1]).resolve() / "isa"
    hedef = Path(sys.argv[1]).resolve() / "derlenmis"
    # Küçük çekirdek C kütüphanesinden yalnızca birkaç bildirim ister.
    (hedef / "baslik").mkdir(parents=True, exist_ok=True)
    (hedef / "baslik" / "string.h").write_text(BASLIK)
    (hedef / "baslik" / "stdio.h").write_text("")
    (hedef / "baslik" / "ctype.h").write_text("")
    isler = []
    for kume in KUMELER:
        for kaynak in sorted((isa / kume).glob("*.S")):
            for ortam in ("p",) if kume in ("rv64si", "rv64mi") else ("p", "v"):
                isler.append((kaynak, ortam, hedef / f"{kume}-{ortam}-{kaynak.stem}"))

    def yap(is_):
        kaynak, ortam, cikti = is_
        return "" if cikti.exists() else derle(kaynak, ortam, cikti)

    with ThreadPoolExecutor(os.cpu_count()) as havuz:
        for (_, _, cikti), hata in zip(isler, havuz.map(yap, isler)):
            if hata:
                print(f"derlenmedi {cikti.name}: {hata.strip().splitlines()[0]}", flush=True)
    dosyalar = [str(cikti) for _, _, cikti in isler if cikti.exists()]
    calistir = ["cargo", "run", "-q", "--release", "-p", "kirmik-komut", "--", "sina", *dosyalar]
    kod = subprocess.run(calistir, cwd=KOK).returncode
    return kod if len(dosyalar) == len(isler) else 1


if __name__ == "__main__":
    sys.exit(main())
