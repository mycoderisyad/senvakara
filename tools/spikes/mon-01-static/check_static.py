"""Minimal ELF check without readelf: prints machine, type, PT_INTERP and DT_NEEDED.
Exit 1 if the file has an interpreter or needed libraries. Usage: python -I check_static.py FILE..."""
import struct, sys

MACHINES = {0x3E: "x86-64", 0xB7: "aarch64"}

def check(path):
    d = open(path, "rb").read()
    assert d[:4] == b"\x7fELF" and d[4] == 2 and d[5] == 1, "not ELF64 little endian"
    e_type, e_machine = struct.unpack_from("<HH", d, 16)
    e_phoff, = struct.unpack_from("<Q", d, 32)
    e_phentsize, e_phnum = struct.unpack_from("<HH", d, 54)
    interp, dyn, loads = None, None, []
    for i in range(e_phnum):
        p_type, _, p_off, p_vaddr, _, p_filesz, _, _ = struct.unpack_from("<IIQQQQQQ", d, e_phoff + i * e_phentsize)
        if p_type == 3:
            interp = d[p_off:p_off + p_filesz].rstrip(b"\0").decode()
        elif p_type == 2:
            dyn = (p_off, p_filesz)
        elif p_type == 1:
            loads.append((p_vaddr, p_off, p_filesz))
    needed = 0
    if dyn:
        for o in range(dyn[0], dyn[0] + dyn[1], 16):
            tag, _ = struct.unpack_from("<qQ", d, o)
            if tag == 1:
                needed += 1
            if tag == 0:
                break
    kind = {2: "EXEC", 3: "DYN (static-pie or dynamic)"}.get(e_type, str(e_type))
    print(f"{path}: machine={MACHINES.get(e_machine, hex(e_machine))} type={kind} "
          f"PT_INTERP={interp!r} PT_DYNAMIC={'yes' if dyn else 'no'} DT_NEEDED={needed}")
    return interp is None and needed == 0

sys.exit(0 if all([check(p) for p in sys.argv[1:]]) else 1)
