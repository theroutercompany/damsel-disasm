# damsel observe capture: gdb script, version 1.
#
# Run as `gdb -nx -batch -q -x THIS_FILE --args PROGRAM ARGS` with
# LC_ALL=C. It reads its settings from the environment (the values are
# numbers and one directory), runs the program, and stops it at the
# system calls that can turn memory the program wrote into code:
#
#   mprotect, pkey_mprotect  make pages executable
#   mmap                     map memory that is writable and executable
#   mremap                   move memory that is writable and executable
#
# At the stop, before the call runs, it reads the pages from the
# program, writes them to capture-NNNN.bin and appends one JSON line to
# capture.jsonl. It changes nothing in the program.
#
# The program controls how many calls it makes, which memory they name
# and every string gdb knows about it, so everything here is bounded:
# captures, bytes per capture, bytes in all, stops, frames per stack,
# the size of the maps file read, and the length of every name kept.
# A bound that is hit is written as a `note` event, the catchpoints are
# removed, and the program runs on untraced. The time limit belongs to
# the caller, which ends gdb (and with it the program) when it passes.

import gdb
import json
import os
import re

SCRIPT_VERSION = 1

OUT = os.environ["DAMSEL_CAPTURE_DIR"]
MAX_CAPTURES = int(os.environ["DAMSEL_CAPTURE_MAX_CAPTURES"])
MAX_CAPTURE_BYTES = int(os.environ["DAMSEL_CAPTURE_MAX_BYTES"])
MAX_TOTAL_BYTES = int(os.environ["DAMSEL_CAPTURE_MAX_TOTAL"])
MAX_STOPS = int(os.environ["DAMSEL_CAPTURE_MAX_STOPS"])
# The program inherits gdb's environment; it does not need to see where
# its memory is being written.
# (gdb copied its environment for the program when it started, so the
# variables are removed from that copy.)
for _name in [name for name in os.environ if name.startswith("DAMSEL_CAPTURE_")]:
    gdb.execute("unset environment " + _name)

MAX_FRAMES = 16
MAX_NAME = 256
MAX_MAPS_BYTES = 8 * 1024 * 1024
MAX_NOTES = 200
PAGE = os.sysconf("SC_PAGE_SIZE")

PROT_WRITE = 2
PROT_EXEC = 4

SYSCALLS = ["mprotect", "pkey_mprotect", "mmap", "mremap"]
# System call numbers of the four calls, by architecture.
SYSCALL_NUMBERS = {
    "i386:x86-64": {9: "mmap", 10: "mprotect", 25: "mremap", 329: "pkey_mprotect"},
    "aarch64": {222: "mmap", 226: "mprotect", 216: "mremap", 288: "pkey_mprotect"},
}
ARGUMENT_REGISTERS = {
    "i386:x86-64": ["rdi", "rsi", "rdx", "r10", "r8", "r9"],
    "aarch64": ["x0", "x1", "x2", "x3", "x4", "x5"],
}

events = open(os.path.join(OUT, "capture.jsonl"), "w", buffering=1)
state = {
    "captures": 0,
    "bytes": 0,
    "stops": 0,
    "notes": 0,
    "unrecognised": 0,
    "reason": "exited",
    "exit_code": None,
    "pending_mmap": {},
    "started": False,
}
last_stop = {"catchpoint": False, "exited": False, "code": None}


def emit(**event):
    events.write(json.dumps(event, separators=(",", ":")) + "\n")


def note(kind, **fields):
    state["notes"] += 1
    if state["notes"] <= MAX_NOTES:
        emit(event="note", kind=kind, **fields)
    elif state["notes"] == MAX_NOTES + 1:
        emit(event="note", kind="notes_left_out")


def clip(text):
    if text is None:
        return None
    return text[:MAX_NAME]


def on_stop(event):
    last_stop["catchpoint"] = isinstance(event, gdb.BreakpointEvent)


def on_exit(event):
    last_stop["exited"] = True
    last_stop["code"] = getattr(event, "exit_code", None)


gdb.events.stop.connect(on_stop)
gdb.events.exited.connect(on_exit)

gdb.execute("set pagination off")
gdb.execute("set confirm off")
gdb.execute("set width 0")
gdb.execute("set height 0")
gdb.execute("set print inferior-events off")
gdb.execute("set print thread-events off")
gdb.execute("set follow-fork-mode parent")
gdb.execute("set detach-on-fork on")
gdb.execute("handle all nostop noprint pass", to_string=True)
shown = gdb.execute("show architecture", to_string=True)
match = re.search(r'currently "([^"]+)"', shown)
arch = match.group(1) if match else None
if arch not in ARGUMENT_REGISTERS:
    emit(event="fatal", kind="unsupported_architecture", arch=clip(arch))
    events.close()
    gdb.execute("quit 3")

emit(
    event="start",
    script_version=SCRIPT_VERSION,
    gdb_version=clip(gdb.VERSION),
    arch=arch,
    page_size=PAGE,
    syscalls=SYSCALLS,
)

for _name in SYSCALLS:
    gdb.execute("catch syscall " + _name, to_string=True)


def read_maps(pid):
    """The maps of the program: (start, end, perms, offset, path) tuples."""
    try:
        with open("/proc/%d/maps" % pid, "rb") as handle:
            data = handle.read(MAX_MAPS_BYTES + 1)
    except OSError:
        return None
    if len(data) > MAX_MAPS_BYTES:
        return None
    maps = []
    for line in data.decode("utf-8", "replace").splitlines():
        parts = line.split(None, 5)
        if len(parts) < 5:
            continue
        low, _, high = parts[0].partition("-")
        try:
            maps.append(
                (
                    int(low, 16),
                    int(high, 16),
                    parts[1],
                    int(parts[2], 16),
                    parts[5] if len(parts) > 5 else "",
                )
            )
        except ValueError:
            continue
    return maps


def prot_text(prot):
    return "".join(
        [
            "r" if prot & 1 else "-",
            "w" if prot & PROT_WRITE else "-",
            "x" if prot & PROT_EXEC else "-",
        ]
    )


def place(maps, pc):
    for start, end, _, offset, path in maps or []:
        if start <= pc < end:
            return (clip(path) or None, pc - start + offset)
    return (None, None)


def frames(maps):
    out = []
    frame = gdb.newest_frame()
    while frame is not None and len(out) < MAX_FRAMES:
        try:
            pc = frame.pc()
            name = frame.name()
        except gdb.error:
            break
        module, offset = place(maps, pc)
        out.append(
            {"pc": pc, "function": clip(name), "module": module, "file_offset": offset}
        )
        try:
            frame = frame.older()
        except gdb.error:
            break
    return out


def pages_of(maps, address, length, wanted):
    """The runs of whole pages inside [address, address+length) that lie in
    a mapping whose permissions hold the letter `wanted` (or any, for
    None), as (start, end, perms) with the permissions of the mapping."""
    low = address - address % PAGE
    high = address + length
    high += -high % PAGE
    runs = []
    for start, end, perms, _, _ in maps or []:
        if end <= low or start >= high:
            continue
        if wanted is not None and wanted not in perms:
            continue
        lo, hi = max(start, low), min(end, high)
        if runs and runs[-1][1] == lo and runs[-1][2] == perms:
            runs[-1] = (runs[-1][0], hi, perms)
        else:
            runs.append((lo, hi, perms))
    return runs


def capture(syscall, kind, runs, new_prot, thread, maps):
    inferior = gdb.selected_inferior()
    for start, end, old in runs:
        if state["captures"] >= MAX_CAPTURES:
            return "captures"
        room = MAX_TOTAL_BYTES - state["bytes"]
        if room <= 0:
            return "bytes"
        size = end - start
        want = min(size, MAX_CAPTURE_BYTES, room)
        want -= want % PAGE
        if want <= 0:
            note("capture_left_out", address=start, size=size, why="limit_bytes")
            return "bytes"
        try:
            data = bytes(inferior.read_memory(start, want))
        except gdb.MemoryError:
            note("capture_left_out", address=start, size=size, why="unreadable")
            continue
        state["captures"] += 1
        index = state["captures"]
        with open(os.path.join(OUT, "capture-%04d.bin" % index), "wb") as handle:
            handle.write(data)
        state["bytes"] += len(data)
        emit(
            event="capture",
            index=index,
            syscall=syscall,
            kind=kind,
            address=start,
            size=len(data),
            region_size=size,
            truncated=len(data) < size,
            old_prot=old[:3],
            new_prot=prot_text(new_prot),
            pid=inferior.pid,
            tid=thread.ptid[1],
            thread=thread.num,
            thread_name=clip(thread.name),
            frames=frames(maps),
        )
    return None


def classify(syscall, args, maps):
    """What a call that is about to run does to memory: (kind, runs,
    new_prot) when it is a flip or a writable-and-executable mapping,
    else None."""
    if syscall in ("mprotect", "pkey_mprotect"):
        address, length, prot = args[0], args[1], args[2] & 0xFFFFFFFF
        if not prot & PROT_EXEC or length == 0 or address % PAGE:
            return None
        writable = pages_of(maps, address, length, "w")
        if writable:
            return ("writable_to_executable", writable, prot)
        if prot & PROT_WRITE:
            return ("writable_and_executable", pages_of(maps, address, length, "r"), prot)
        return None
    if syscall == "mremap":
        address, length = args[0], args[1]
        if length == 0 or address % PAGE:
            return None
        both = [
            run
            for run in pages_of(maps, address, length, "w")
            if "x" in run[2]
        ]
        if both:
            return ("writable_and_executable_moved", both, PROT_WRITE | PROT_EXEC)
    return None


def register(frame, name):
    return int(frame.read_register(name).cast(gdb.lookup_type("unsigned long")))


def stop_kind(frame):
    """(direction, syscall name) of a stop at a syscall catchpoint, from
    the registers: where the kernel reports a stop at the entry of a
    call, x86-64 holds -ENOSYS in rax and arm64 holds 0 in x7 (1 at the
    exit)."""
    if arch == "i386:x86-64":
        number = register(frame, "orig_rax")
        entry = register(frame, "rax") == (-38) & 0xFFFFFFFFFFFFFFFF
    else:
        number = register(frame, "x8")
        entry = register(frame, "x7") == 0
    name = SYSCALL_NUMBERS[arch].get(number)
    if name is None:
        return None
    return ("call" if entry else "return", name)


def handle():
    thread = gdb.selected_thread()
    frame = gdb.selected_frame()
    kind = stop_kind(frame)
    if kind is None:
        state["unrecognised"] += 1
        return
    direction, syscall = kind
    inferior = gdb.selected_inferior()
    key = (inferior.pid, thread.ptid[1])
    if direction == "return":
        pending = state["pending_mmap"].pop(key, None)
        if pending is not None and syscall == "mmap":
            result = register(frame, "rax" if arch == "i386:x86-64" else "x0")
            if result < 0xFFFFFFFFFFFFF000:
                note(
                    "writable_and_executable_mapping",
                    syscall="mmap",
                    address=result,
                    size=pending["size"],
                    new_prot=prot_text(pending["prot"]),
                    pid=inferior.pid,
                    tid=thread.ptid[1],
                    why="the memory is new and holds no code yet; nothing was saved",
                )
        return
    args = [register(frame, name) for name in ARGUMENT_REGISTERS[arch]]
    if syscall == "mmap":
        prot = args[2] & 0xFFFFFFFF
        if prot & PROT_WRITE and prot & PROT_EXEC and args[1] > 0:
            state["pending_mmap"][key] = {"size": args[1], "prot": prot}
        return
    maps = read_maps(inferior.pid)
    if maps is None:
        note("maps_unreadable", syscall=syscall, pid=inferior.pid)
        return
    found = classify(syscall, args, maps)
    if found is None:
        return
    kind, runs, prot = found
    if not runs:
        return
    return capture(syscall, kind, runs, prot, thread, maps)


def stop_catching(reason, **fields):
    state["reason"] = "limit"
    note("limit_reached", limit=reason, **fields)
    for point in list(gdb.breakpoints() or []):
        point.delete()


def step():
    """Called at every stop, and once when the program has exited. Sets
    the gdb variable $damsel_go to 1 while the program is to be
    continued."""
    inferior = gdb.selected_inferior()
    if not state["started"]:
        state["started"] = True
        emit(event="running", pid=inferior.pid)
    if last_stop["exited"] or inferior.pid == 0:
        gdb.set_convenience_variable("damsel_go", 0)
        return
    if last_stop["catchpoint"]:
        state["stops"] += 1
        try:
            hit = handle()
        except gdb.error as error:
            note("stop_failed", why=clip(str(error)))
            hit = None
        if hit is not None:
            stop_catching(hit)
        elif state["stops"] >= MAX_STOPS:
            stop_catching("stops")
    else:
        state["unrecognised"] += 1
    last_stop["catchpoint"] = False
    gdb.set_convenience_variable("damsel_go", 1)


def finish():
    emit(
        event="end",
        reason=state["reason"],
        started=state["started"],
        exit_code=last_stop["code"],
        captures=state["captures"],
        bytes=state["bytes"],
        stops=state["stops"],
        unrecognised_stops=state["unrecognised"],
    )
    events.close()
