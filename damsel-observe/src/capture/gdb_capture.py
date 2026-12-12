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
#   shmat                    attaches a SysV segment: executable memory that
#                            another attachment wrote, or a writable and
#                            executable attachment (noted)
#   personality              READ_IMPLIES_EXEC (noted, not captured)
#   munmap, shmdt            only to forget that the memory was writable
#
# The calls are caught by number, from the table below: the name table
# of a gdb differs by architecture (gdb 15.1 on arm64 has no
# `pkey_mprotect`).
#
# At the stop, before the call runs, it reads the pages from the
# program, writes them to capture-NNNN.bin and appends one JSON line to
# capture.jsonl. At the stop where the call returns it checks the
# result, and reads the pages again when they can no longer be written.
# It changes nothing in the program.
#
# A child that the program forks is not followed: gdb 15 does not catch
# system calls in a child that it keeps (detach-on-fork off), and the
# program that waits for such a child would not go on. The fork is
# noted. When gdb ends (the time limit, a signal to damsel, damsel
# killed, the program exits) every process below it is ended too: damsel
# makes gdb the subreaper of its processes, so one whose parent has exited
# is still below gdb.
#
# The program controls how many calls it makes, which memory they name
# and every string gdb knows about it, so everything here is bounded:
# captures, bytes per capture, bytes in all, stops, frames per stack,
# the size of the maps file read, and the length of every name kept.
# A bound that is hit is written as a `note` event, the catchpoints are
# removed, and the program runs on untraced. The time limit belongs to
# the caller, which ends gdb (and with it the program) when it passes.

import bisect
import gdb
import hashlib
import json
import os
import re
import signal as signals
import time

SCRIPT_VERSION = 1

OUT = os.environ["DAMSEL_CAPTURE_DIR"]
MAX_CAPTURES = int(os.environ["DAMSEL_CAPTURE_MAX_CAPTURES"])
MAX_CAPTURE_BYTES = int(os.environ["DAMSEL_CAPTURE_MAX_BYTES"])
MAX_TOTAL_BYTES = int(os.environ["DAMSEL_CAPTURE_MAX_TOTAL"])
MAX_STOPS = int(os.environ["DAMSEL_CAPTURE_MAX_STOPS"])
# The program inherits gdb's environment; it does not need to see where
# its memory is being written. (gdb copied its environment for the
# program when it started, so the variables are removed from that copy.)
# Only these names: a name from the caller's environment must never
# become part of a gdb command.
for _name in (
    "DAMSEL_CAPTURE_DIR",
    "DAMSEL_CAPTURE_MAX_CAPTURES",
    "DAMSEL_CAPTURE_MAX_BYTES",
    "DAMSEL_CAPTURE_MAX_TOTAL",
    "DAMSEL_CAPTURE_MAX_STOPS",
):
    gdb.execute("unset environment " + _name)

MAX_FRAMES = 16
MAX_NAME = 256
MAX_MAPS_BYTES = 8 * 1024 * 1024
MAX_NOTES = 200
MAX_EVER_RANGES = 2048
MAX_PENDING = 4096
MAX_PROC_ENTRIES = 50000
MAX_ROUNDS = 50
PAGE = os.sysconf("SC_PAGE_SIZE")

PROT_WRITE = 2
PROT_EXEC = 4
MAP_SHARED = 1
MAP_ANONYMOUS = 0x20
MAP_FIXED = 0x10
MREMAP_FIXED = 2
MREMAP_DONTUNMAP = 4
PROT_GROWSDOWN = 0x01000000
SHM_RDONLY = 0o10000
SHM_EXEC = 0o100000
# arm64: the kernel clears the top byte of the address of mprotect, munmap
# and the old address of mremap.
TAG_MASK = (1 << 56) - 1
READ_IMPLIES_EXEC = 0x0400000

SYSCALLS = [
    "mprotect",
    "pkey_mprotect",
    "mmap",
    "mremap",
    "personality",
    "munmap",
    "shmat",
    "shmdt",
]
# System call numbers of the calls, by architecture. A program that calls
# the 32-bit interface of an x86-64 kernel (`int 0x80`) or the x32
# interface uses other numbers, and is not caught.
SYSCALL_NUMBERS = {
    "i386:x86-64": {
        9: "mmap",
        10: "mprotect",
        25: "mremap",
        329: "pkey_mprotect",
        135: "personality",
        11: "munmap",
        30: "shmat",
        67: "shmdt",
    },
    "aarch64": {
        222: "mmap",
        226: "mprotect",
        216: "mremap",
        288: "pkey_mprotect",
        92: "personality",
        215: "munmap",
        196: "shmat",
        197: "shmdt",
    },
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
    "pending": {},
    "started": False,
    "ever_full": False,
    "shm_full": False,
    "forks": 0,
    "failed": False,
}
last_stop = {
    "catchpoint": False,
    "fork": False,
    "exec": False,
    "exited": False,
    "code": None,
    "signal": None,
}
# Ranges of memory that were writable at some point, by process: sorted
# (start, end) pairs, kept to MAX_EVER_RANGES.
ever_writable = {}
# SysV segments (by inode of the attachment) that were attached writable,
# by process.
shm_written = {}
# The processes that attached a SysV segment (the attachments themselves
# are read from the memory map when they are needed).
shm_seen = set()
# (pid, segment, lower address, higher address) of the pairs that were noted: a
# pair is noted once, however often a call touches it again.
shm_noted = set()
fork_points = set()
exec_points = set()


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
    last_stop["fork"] = last_stop["catchpoint"] and any(
        point.number in fork_points for point in event.breakpoints
    )
    last_stop["exec"] = last_stop["catchpoint"] and any(
        point.number in exec_points for point in event.breakpoints
    )


def on_exit(event):
    last_stop["exited"] = True
    last_stop["code"] = getattr(event, "exit_code", None)
    if last_stop["code"] is None:
        # A program that a signal ended has no exit code; gdb keeps the
        # signal in $_exitsignal.
        try:
            number = gdb.convenience_variable("_exitsignal")
            last_stop["signal"] = None if number is None else int(number)
        except (gdb.error, ValueError, TypeError):
            pass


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
# The program is started by gdb itself and not through $SHELL, whose
# start-up files would run under the trace.
gdb.execute("set startup-with-shell off")
try:
    gdb.execute("set debuginfod enabled off")
except gdb.error:
    pass  # a gdb built without debuginfod has no such setting
gdb.execute("handle all nostop noprint pass", to_string=True)
# `all` leaves out SIGINT and SIGTRAP: the program gets the interrupt it
# would get without gdb.
gdb.execute("handle SIGINT nostop noprint pass", to_string=True)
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

gdb.execute(
    "catch syscall " + " ".join(str(number) for number in sorted(SYSCALL_NUMBERS[arch])),
    to_string=True,
)
for _name in ("fork", "vfork"):
    gdb.execute("catch " + _name, to_string=True)
    fork_points.add(gdb.breakpoints()[-1].number)
# A new program in the same process: what was writable before is gone.
gdb.execute("catch exec", to_string=True)
exec_points.add(gdb.breakpoints()[-1].number)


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


def span(address, length):
    """[low, high) of the whole pages that hold [address, address+length)."""
    low = address - address % PAGE
    high = address + length
    high += -high % PAGE
    return low, high


def pages_of(maps, address, length, wanted):
    """The runs of whole pages inside [address, address+length) that lie in
    a mapping whose permissions hold the letter `wanted` (or any, for
    None), as (start, end, perms) with the permissions of the mapping."""
    low, high = span(address, length)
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


def remember_writable(pid, address, length):
    """Note that [address, address+length) was writable. The set is
    bounded; past the bound the lowest range is forgotten, once, with a
    note."""
    if length <= 0:
        return
    low, high = span(address, length)
    ranges = ever_writable.setdefault(pid, [])
    at = bisect.bisect_left(ranges, (low,))
    if at > 0 and ranges[at - 1][1] >= low:
        at -= 1
    while at < len(ranges) and ranges[at][0] <= high:
        low = min(low, ranges[at][0])
        high = max(high, ranges[at][1])
        del ranges[at]
    ranges.insert(at, (low, high))
    if len(ranges) > MAX_EVER_RANGES:
        del ranges[0]
        if not state["ever_full"]:
            state["ever_full"] = True
            note(
                "writable_history_full",
                why="more than %d separate writable ranges; the lowest were forgotten, so a flip of one of them in two steps may be missed"
                % MAX_EVER_RANGES,
            )


def forget_writable(pid, address, length):
    """Note that [address, address+length) holds nothing that was
    writable any more (it was unmapped or replaced)."""
    if length <= 0:
        return
    low, high = span(address, length)
    ranges = ever_writable.get(pid)
    if not ranges:
        return
    at = bisect.bisect_left(ranges, (low,))
    if at > 0:
        at -= 1
    kept = []
    while at < len(ranges) and ranges[at][0] < high:
        start, end = ranges.pop(at)
        if end <= low:
            kept.append((start, end))
            continue
        if start < low:
            kept.append((start, low))
        if end > high:
            kept.append((high, end))
    for piece in kept:
        bisect.insort(ranges, piece)


def was_writable(pid, low, high):
    """The parts of [low, high) that were writable at some point."""
    out = []
    ranges = ever_writable.get(pid, [])
    at = bisect.bisect_left(ranges, (low,))
    if at > 0:
        at -= 1
    while at < len(ranges) and ranges[at][0] < high:
        lo, hi = max(low, ranges[at][0]), min(high, ranges[at][1])
        if lo < hi:
            out.append((lo, hi))
        at += 1
    return out


def flip_runs(maps, pid, address, length):
    """The pages in [address, address+length) that are writable now, or
    were writable and are not executable (a flip in two steps, such as
    RW -> R -> RX), as (start, end, perms) runs."""
    low, high = span(address, length)
    runs = []
    for start, end, perms, _, _ in maps or []:
        if end <= low or start >= high:
            continue
        lo, hi = max(start, low), min(end, high)
        if "w" in perms:
            pieces = [(lo, hi)]
        elif "x" not in perms:
            pieces = was_writable(pid, lo, hi)
        else:
            pieces = []
        for piece in pieces:
            if runs and runs[-1][1] == piece[0] and runs[-1][2] == perms:
                runs[-1] = (runs[-1][0], piece[1], perms)
            else:
                runs.append((piece[0], piece[1], perms))
    return runs


def read_runs(inferior, start, want):
    """The bytes of [start, start+want) as (address, bytes) runs, and the
    unreadable runs as (address, size). A page that cannot be read (past
    the end of a file, say) ends a run and does not drop the others."""
    try:
        return [(start, bytes(inferior.read_memory(start, want)))], []
    except gdb.MemoryError:
        pass
    runs = []
    current = None
    missing = []
    for address in range(start, start + want, PAGE):
        try:
            page = bytes(inferior.read_memory(address, PAGE))
        except gdb.MemoryError:
            if missing and missing[-1][0] + missing[-1][1] == address:
                missing[-1] = (missing[-1][0], missing[-1][1] + PAGE)
            else:
                missing.append((address, PAGE))
            current = None
            continue
        if current is None:
            current = [address, bytearray()]
            runs.append(current)
        current[1].extend(page)
    return [(address, bytes(data)) for address, data in runs], missing


def capture(syscall, kind, runs, new_prot, thread, maps):
    """Save the pages of `runs`. Returns (limit that was hit or None, the
    captures made: dicts with the index, address, size and a digest)."""
    inferior = gdb.selected_inferior()
    made = []
    for start, end, old in runs:
        if state["captures"] >= MAX_CAPTURES:
            return "captures", made
        room = MAX_TOTAL_BYTES - state["bytes"]
        if room <= 0:
            return "bytes", made
        size = end - start
        want = min(size, MAX_CAPTURE_BYTES, room)
        want -= want % PAGE
        if want <= 0:
            note("capture_left_out", address=start, size=size, why="limit_bytes")
            return "bytes", made
        pieces, missing = read_runs(inferior, start, want)
        for address, size_left in missing:
            note(
                "capture_left_out",
                address=address,
                size=size_left,
                why="unreadable",
                syscall=syscall,
            )
        for address, data in pieces:
            if state["captures"] >= MAX_CAPTURES:
                return "captures", made
            state["captures"] += 1
            index = state["captures"]
            name = os.path.join(OUT, "capture-%04d.bin" % index)
            with open(name, "wb") as handle:
                handle.write(data)
            state["bytes"] += len(data)
            emit(
                event="capture",
                index=index,
                syscall=syscall,
                kind=kind,
                address=address,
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
            made.append(
                {
                    "index": index,
                    "address": address,
                    "size": len(data),
                    "digest": hashlib.sha256(data).digest(),
                    "path": name,
                }
            )
    return None, made


def classify(syscall, args, maps, pid):
    """What a call that is about to run does to memory: (kind, runs,
    new_prot) when it is a flip or a writable-and-executable mapping,
    else None."""
    if syscall in ("mprotect", "pkey_mprotect"):
        address, length, prot = args[0], args[1], args[2] & 0xFFFFFFFF
        if not prot & PROT_EXEC or length == 0 or address % PAGE:
            return None
        flipped = flip_runs(maps, pid, address, length)
        if flipped:
            return ("writable_to_executable", flipped, prot)
        if prot & PROT_WRITE:
            return (
                "writable_and_executable",
                pages_of(maps, address, length, "r"),
                prot,
            )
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


def signed(value):
    return value - (1 << 64) if value >= (1 << 63) else value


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


def forget_process(pid):
    """Nothing is known any more of the memory of `pid`."""
    ever_writable.pop(pid, None)
    shm_written.pop(pid, None)
    shm_seen.discard(pid)
    for pair in [pair for pair in shm_noted if pair[0] == pid]:
        shm_noted.discard(pair)
    for key in [key for key in state["pending"] if key[0] == pid]:
        del state["pending"][key]


def keep_pending(key, value):
    pending = state["pending"]
    pending.pop(key, None)
    if len(pending) >= MAX_PENDING:
        del pending[next(iter(pending))]
    pending[key] = value


def memory_file_note(inferior, thread, fd):
    try:
        target = os.readlink("/proc/%d/fd/%d" % (inferior.pid, fd))
    except OSError:
        return
    if target.startswith("/memfd:"):
        note(
            "memfd_shared_writable",
            syscall="mmap",
            pid=inferior.pid,
            tid=thread.ptid[1],
            why="a memory file is mapped shared and writable; another mapping of it can be executable without a call that changes protection, and that is not seen",
        )


def follow_move(pid, pending, new_address):
    """A mremap that moved memory: what was writable there is writable
    history at the new address, and gone from the old one (unless the
    old mapping stays, MREMAP_DONTUNMAP)."""
    low, high = pending["old"]
    new_length = pending["new_size"] + -pending["new_size"] % PAGE
    if new_address == low:
        # Shrunk in place: the tail is gone.
        if not pending["alias"] and new_length < high - low:
            forget_writable(pid, low + new_length, high - low - new_length)
        return
    # What was at the new address (MREMAP_FIXED replaces it) is gone.
    forget_writable(pid, new_address, new_length)
    for start, end in pending["pieces"]:
        offset = start - low
        length = min(end - start, pending["new_size"] - offset)
        if length > 0:
            remember_writable(pid, new_address + offset, length)
    # An old size of 0 maps the same memory a second time: the old
    # mapping stays.
    if not pending["alias"] and not pending["flags"] & MREMAP_DONTUNMAP:
        forget_writable(pid, low, high - low)


def shm_maps(pid):
    """The mappings of `pid` as (start, end, perms, offset, inode, name)
    tuples, or None when the map cannot be read."""
    try:
        with open("/proc/%d/maps" % pid, "rb") as handle:
            data = handle.read(MAX_MAPS_BYTES + 1)
    except OSError:
        return None
    if len(data) > MAX_MAPS_BYTES:
        return None
    lines = []
    for line in data.decode("utf-8", "replace").splitlines():
        parts = line.split(None, 5)
        if len(parts) < 5:
            continue
        low, _, high = parts[0].partition("-")
        try:
            lines.append(
                (
                    int(low, 16),
                    int(high, 16),
                    parts[1],
                    int(parts[2], 16),
                    int(parts[4]),
                    parts[5] if len(parts) > 5 else "",
                )
            )
        except ValueError:
            continue
    return lines


def mapping_at(lines, address):
    for line in lines:
        if line[0] <= address < line[1]:
            return line
    return None


def other_attachments(lines, line):
    """The mappings of the same SysV segment as `line` (same inode and
    name) that reach some of the same bytes of it, at another address."""
    start, end, _, offset, inode, name = line
    if not name.startswith("/SYSV"):
        return []
    return [
        other
        for other in lines
        if other[4] == inode
        and other[5] == name
        and other[0] != start
        and other[3] < offset + (end - start)
        and offset < other[3] + (other[1] - other[0])
    ]


def note_shared_writable_and_executable(syscall, line, inferior, thread):
    note(
        "shared_writable_and_executable",
        syscall=syscall,
        address=line[0],
        size=line[1] - line[0],
        pid=inferior.pid,
        tid=thread.ptid[1],
        why="a segment is writable at one address and executable at another at the same time: only the bytes at the moment the executable attachment appears are saved, and a write through the other attachment later is not seen",
    )


def note_pairs_once(syscall, line, others, inferior, thread):
    """Note `line` as writable at one address and executable at another,
    unless every pair of it with one of `others` was noted before: a pair
    is noted once, however often a call touches it again (a pair that is
    new is noted even if another pair of the same mapping was)."""
    pairs = [
        (inferior.pid, line[4], min(line[0], other[0]), max(line[0], other[0]))
        for other in others
    ]
    fresh = [pair for pair in pairs if pair not in shm_noted]
    if not fresh:
        return
    for pair in fresh:
        if len(shm_noted) < MAX_NOTES * 16:
            shm_noted.add(pair)
    note_shared_writable_and_executable(syscall, line, inferior, thread)


def finish_shmat(pending, result, inferior, thread):
    """A SysV segment was attached at `result`. Writable, or a segment that
    was attached writable before (its bytes are the program's): remembered
    as memory that was written. Executable: a segment that was attached
    writable is memory the program wrote (saved now). A segment that is
    writable at one address and executable at another at the same time
    (in either order, whatever made it so) is noted: a write through the
    one is not seen at the other."""
    address = result & 0xFFFFFFFFFFFFFFFF
    shm_seen.add(inferior.pid)
    lines = shm_maps(inferior.pid)
    if lines is None:
        note("maps_unreadable", syscall="shmat", pid=inferior.pid)
        return None
    found = mapping_at(lines, address)
    if found is None:
        return None
    start, end, perms, _, inode, _ = found
    written = shm_written.setdefault(inferior.pid, set())
    writable = "w" in perms
    executable = "x" in perms
    was_written = inode in written
    other = other_attachments(lines, found)
    if writable and not was_written:
        if len(written) < MAX_EVER_RANGES:
            written.add(inode)
        elif not state["shm_full"]:
            state["shm_full"] = True
            note(
                "writable_history_full",
                why="more than %d segments were attached writable; later ones are not remembered, so from now on every segment attached executable is saved at the attach as if it had been written"
                % MAX_EVER_RANGES,
            )
    if writable or was_written or state["shm_full"]:
        remember_writable(inferior.pid, start, end - start)
    if (writable and (executable or any("x" in o[2] for o in other))) or (
        executable and any("w" in o[2] for o in other)
    ):
        if not (writable and executable):
            want = "x" if writable else "w"
            note_pairs_once(
                "shmat",
                found,
                [o for o in other if want in o[2]],
                inferior,
                thread,
            )
    if not executable:
        return None
    if writable:
        note(
            "writable_and_executable_mapping",
            syscall="shmat",
            address=start,
            size=end - start,
            new_prot=prot_text(PROT_WRITE | PROT_EXEC | 1),
            pid=inferior.pid,
            tid=thread.ptid[1],
            why="a segment attached writable and executable; the memory holds no code yet, nothing was saved",
        )
        return None
    if not (was_written or state["shm_full"]):
        return None
    maps = read_maps(inferior.pid)
    hit, _ = capture(
        "shmat",
        "writable_to_executable",
        [(start, end, "rw-p")],
        PROT_EXEC | 1,
        thread,
        maps,
    )
    return hit


MAX_SNAPSHOT = 4096


def attachment_parts(lines, address):
    """What a `shmdt` of `address` may end, as (start, end, inode) tuples:
    the mapping that starts there and every SysV mapping above it that
    lies as far from `address` as it is into its segment (the kernel's own
    test: an attachment that `mprotect` split is several mappings, and a
    mapping other than the attachment may sit at `address`, so a part that
    the kernel detaches need not be the one at `address`). More is looked
    at again than goes, never less. When nothing starts at `address` the
    kernel still detaches what lies above it, so the mappings above are
    looked at all the same. At most MAX_SNAPSHOT."""
    parts = []
    for line in lines:
        if line[0] == address:
            parts.append((line[0], line[1], line[4]))
            break
    for line in lines:
        if len(parts) >= MAX_SNAPSHOT:
            break
        if (
            line[0] > address
            and line[5].startswith("/SYSV")
            and (line[0] - address) // PAGE == line[3] // PAGE
        ):
            parts.append((line[0], line[1], line[4]))
    return parts


def finish_shmdt(pending, inferior):
    """A `shmdt` returned: what was known of the memory it ended as
    writable is gone (the segment itself keeps its bytes, and stays in the
    set of written segments). The call succeeds for any mapping that
    starts at its address, so each mapping that it may have ended is
    looked at again: one that is still there, as it was, was not detached."""
    lines = shm_maps(inferior.pid)
    if lines is None:
        return
    now = {(line[0], line[1], line[4]) for line in lines}
    for part in pending["parts"]:
        if part not in now:
            forget_writable(inferior.pid, part[0], part[1] - part[0])
            # A segment attached again at these addresses is noted again.
            for pair in [
                pair
                for pair in shm_noted
                if pair[0] == inferior.pid
                and pair[1] == part[2]
                and part[0] in (pair[2], pair[3])
            ]:
                shm_noted.discard(pair)


def check_shared_executable(syscall, low, high, inferior, thread):
    """`mprotect` made [low, high) executable: a mapping of a SysV segment
    in it that has a writable mapping of the same bytes elsewhere is noted."""
    lines = shm_maps(inferior.pid)
    if lines is None:
        note("maps_unreadable", syscall=syscall, pid=inferior.pid)
        return
    for line in lines:
        if line[1] <= low or line[0] >= high:
            continue
        if not line[5].startswith("/SYSV") or ("x" in line[2]) == ("w" in line[2]):
            continue
        want = "w" if "x" in line[2] else "x"
        note_pairs_once(
            syscall,
            line,
            [other for other in other_attachments(lines, line) if want in other[2]],
            inferior,
            thread,
        )


def finish_call(key, pending, frame, inferior, thread):
    """The stop where a call that was seen to begin has returned."""
    result = signed(register(frame, "rax" if arch == "i386:x86-64" else "x0"))
    failed = -4096 < result < 0
    syscall = pending["syscall"]
    if syscall == "shmat":
        return None if failed else finish_shmat(pending, result, inferior, thread)
    if syscall == "shmdt":
        if not failed:
            finish_shmdt(pending, inferior)
        return None
    if syscall == "munmap":
        if not failed:
            forget_writable(inferior.pid, *pending["forget"])
        return None
    if syscall == "mmap":
        if failed:
            return None
        address = result & 0xFFFFFFFFFFFFFFFF
        if pending["fixed"]:
            forget_writable(inferior.pid, address, pending["size"])
        if pending["prot"] & PROT_WRITE:
            remember_writable(inferior.pid, address, pending["size"])
        if not (pending["prot"] & PROT_WRITE and pending["prot"] & PROT_EXEC):
            return None
        if pending["anonymous"]:
            note(
                "writable_and_executable_mapping",
                syscall="mmap",
                address=address,
                size=pending["size"],
                new_prot=prot_text(pending["prot"]),
                pid=inferior.pid,
                tid=thread.ptid[1],
                why="the memory is new and holds no code yet; nothing was saved",
            )
            return None
        # A mapping of a file holds the file's bytes at once.
        maps = read_maps(inferior.pid)
        if maps is None:
            note("maps_unreadable", syscall="mmap", pid=inferior.pid)
            return None
        runs = pages_of(maps, address, pending["size"], "x")
        if not runs:
            return None
        hit, _ = capture("mmap", "writable_and_executable", runs, pending["prot"], thread, maps)
        return hit
    # mprotect, pkey_mprotect, mremap: the history, then judge the captures
    # made at the entry.
    if not failed:
        if pending.get("remember"):
            remember_writable(inferior.pid, *pending["remember"])
        if pending.get("shared"):
            check_shared_executable(syscall, *pending["shared"], inferior, thread)
        if syscall == "mremap":
            follow_move(inferior.pid, pending, result & 0xFFFFFFFFFFFFFFFF)
            if pending["alias"]:
                note(
                    "shared_mapping_aliased",
                    syscall="mremap",
                    address=result & 0xFFFFFFFFFFFFFFFF,
                    size=pending["new_size"],
                    pid=inferior.pid,
                    tid=thread.ptid[1],
                    why="shared memory is mapped a second time; one mapping can be executable while the other is writable, and a write through the other mapping after the flip is not seen",
                )
    for made in pending["captures"]:
        outcome = {}
        if failed:
            outcome["call_failed"] = True
            outcome["result"] = result
        elif pending["verify"]:
            try:
                now = bytes(inferior.read_memory(made["address"], made["size"]))
            except gdb.MemoryError:
                now = None
            if now is not None and hashlib.sha256(now).digest() != made["digest"]:
                with open(made["path"], "wb") as handle:
                    handle.write(now)
                outcome["changed_after_capture"] = True
                note(
                    "changed_after_capture",
                    syscall=syscall,
                    address=made["address"],
                    size=made["size"],
                    pid=inferior.pid,
                    why="capture %d: the bytes changed between the start of the call and its end (another thread wrote); the saved file holds the later bytes, which are the ones that can run"
                    % made["index"],
                )
        if outcome:
            emit(event="outcome", index=made["index"], **outcome)
    return None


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
        pending = state["pending"].pop(key, None)
        if pending is None or pending["syscall"] != syscall:
            return
        return finish_call(key, pending, frame, inferior, thread)
    args = [register(frame, name) for name in ARGUMENT_REGISTERS[arch]]
    if arch == "aarch64" and syscall in ("mprotect", "pkey_mprotect", "munmap", "mremap"):
        args[0] &= TAG_MASK
    if syscall == "shmat":
        keep_pending(key, {"syscall": "shmat"})
        return
    if syscall == "shmdt":
        lines = shm_maps(inferior.pid)
        parts = attachment_parts(lines, args[0]) if lines else []
        if parts:
            keep_pending(key, {"syscall": "shmdt", "parts": parts})
        return
    if syscall == "personality":
        if args[0] & 0xFFFFFFFF != 0xFFFFFFFF and args[0] & READ_IMPLIES_EXEC:
            note(
                "read_implies_exec",
                syscall="personality",
                pid=inferior.pid,
                tid=thread.ptid[1],
                why="READ_IMPLIES_EXEC is set: from now on readable memory is also executable without a call that asks for it, and that is not seen",
            )
        return
    if syscall == "mmap":
        prot = args[2] & 0xFFFFFFFF
        flags = args[3] & 0xFFFFFFFF
        fd = args[4] & 0xFFFFFFFF
        if fd >= 1 << 31:
            fd -= 1 << 32
        if args[1] > 0 and (prot & PROT_WRITE or flags & MAP_FIXED):
            anonymous = bool(flags & MAP_ANONYMOUS)
            if prot & PROT_WRITE and flags & MAP_SHARED and not anonymous and fd >= 0:
                memory_file_note(inferior, thread, fd)
            keep_pending(
                key,
                {
                    "syscall": "mmap",
                    "size": args[1],
                    "prot": prot,
                    "anonymous": anonymous,
                    "fixed": bool(flags & MAP_FIXED),
                },
            )
        return
    if syscall == "munmap":
        if args[1] > 0 and not args[0] % PAGE:
            keep_pending(
                key, {"syscall": "munmap", "forget": (args[0], args[1])}
            )
        return
    maps = read_maps(inferior.pid)
    if maps is None:
        note("maps_unreadable", syscall=syscall, pid=inferior.pid)
        return
    # Whatever of the range is writable now has been writable: this is
    # what makes a flip in two steps (RW, R, RX) of the heap, .data, the
    # stack or moved memory seen, with no call that made it writable.
    pieces = []
    # An old size of 0 for mremap maps the same memory again, of the new size.
    alias = syscall == "mremap" and args[1] == 0
    length = args[2] if alias else args[1]
    if length and not args[0] % PAGE:
        # PROT_GROWSDOWN: the kernel changes from the start of the mapping
        # that holds the address, not from the address.
        if syscall != "mremap" and args[2] & PROT_GROWSDOWN:
            for start, end, _, _, _ in maps:
                if start <= args[0] < end:
                    args[1] += args[0] - start
                    args[0] = start
                    length = args[1]
                    break
        for run in pages_of(maps, args[0], length, "w"):
            remember_writable(inferior.pid, run[0], run[1] - run[0])
        if syscall == "mremap":
            low, high = span(args[0], length)
            pieces = was_writable(inferior.pid, low, high)
    found = classify(syscall, args, maps, inferior.pid)
    hit = None
    made = []
    if found is not None and found[1]:
        kind_name, runs, prot = found
        hit, made = capture(syscall, kind_name, runs, prot, thread, maps)
    prot = args[2] & 0xFFFFFFFF if syscall != "mremap" else None
    # A call that asks for write makes the range writable only if it
    # succeeds: it is remembered at its return.
    remember = None
    if (
        syscall != "mremap"
        and prot & PROT_WRITE
        and args[1]
        and not args[0] % PAGE
    ):
        remember = (args[0], args[1])
    # A call that makes memory executable, in a process that attached a
    # SysV segment: judged at its return, when it has succeeded.
    shared = None
    if (
        syscall != "mremap"
        and prot & (PROT_EXEC | PROT_WRITE)
        and args[1]
        and not args[0] % PAGE
        and inferior.pid in shm_seen
    ):
        shared = span(args[0], args[1])
    if made or remember or shared or syscall == "mremap":
        entry = {
            "syscall": syscall,
            "captures": made,
            "verify": syscall != "mremap" and not prot & PROT_WRITE,
            "remember": remember,
            "shared": shared,
        }
        if syscall == "mremap":
            entry["pieces"] = pieces
            entry["alias"] = alias
            entry["old"] = span(args[0], length)
            entry["new_size"] = args[2]
            entry["flags"] = args[3]
        keep_pending(key, entry)
    return hit


def stop_catching(reason, **fields):
    state["reason"] = "limit"
    note("limit_reached", limit=reason, **fields)
    for point in list(gdb.breakpoints() or []):
        point.delete()


def processes_below(root):
    """The processes below `root` that have not ended, as (pid, start
    time) pairs, by their parents in /proc, and whether a bound cut the
    look."""
    children = {}
    cut = False
    try:
        names = os.listdir("/proc")
    except OSError:
        return [], False
    if len(names) > MAX_PROC_ENTRIES:
        cut = True
    for name in names[:MAX_PROC_ENTRIES]:
        if not name.isdigit():
            continue
        try:
            with open("/proc/%s/stat" % name, "rb") as handle:
                stat = handle.read(4096).decode("utf-8", "replace")
        except OSError:
            continue
        fields = stat[stat.rfind(")") + 1 :].split()
        if len(fields) > 19 and fields[1].isdigit() and fields[0] not in ("Z", "X"):
            children.setdefault(int(fields[1]), []).append((int(name), fields[19]))
    found = []
    seen = set()
    queue = [root]
    while queue:
        for entry in children.get(queue.pop(), []):
            if len(found) >= MAX_PENDING:
                cut = True
            elif entry not in seen:
                seen.add(entry)
                found.append(entry)
                queue.append(entry[0])
    return found, cut


def start_time(pid):
    try:
        with open("/proc/%d/stat" % pid, "rb") as handle:
            stat = handle.read(4096).decode("utf-8", "replace")
    except OSError:
        return None
    fields = stat[stat.rfind(")") + 1 :].split()
    return fields[19] if len(fields) > 19 else None


def signal_process(entry, number):
    """Send `number` to the process, if it is still the one that was
    seen (a number can be used again)."""
    if start_time(entry[0]) != entry[1]:
        return
    try:
        os.kill(entry[0], number)
    except OSError:
        pass


def on_gdb_exiting(event):
    """gdb is ending (it was asked to, or damsel was, or the program
    exited): what the program started goes with it, including what its
    children started and left. Everything below gdb is stopped, again
    until a look finds nothing new (a stopped process cannot fork), then
    killed, and the look is repeated until nothing is left."""
    me = os.getpid()
    known = []
    known_set = set()
    cut = False
    for _ in range(MAX_ROUNDS):
        found, bounded = processes_below(me)
        cut = cut or bounded
        fresh = [entry for entry in found if entry not in known_set]
        if not fresh:
            break
        for entry in fresh:
            signal_process(entry, signals.SIGSTOP)
            known.append(entry)
            known_set.add(entry)
    else:
        cut = True
    for _ in range(MAX_ROUNDS):
        for entry in known:
            signal_process(entry, signals.SIGKILL)
        found, bounded = processes_below(me)
        cut = cut or bounded
        if not found:
            break
        for entry in found:
            if entry not in known_set:
                signal_process(entry, signals.SIGSTOP)
                known.append(entry)
                known_set.add(entry)
        time.sleep(0.01)
    if cut:
        try:
            with open(os.path.join(OUT, "capture.jsonl"), "a") as handle:
                handle.write(
                    json.dumps(
                        {
                            "event": "note",
                            "kind": "process_walk_bounded",
                            "why": "more processes below gdb than are looked at, or too many rounds: a process may have been left running",
                        },
                        separators=(",", ":"),
                    )
                    + "\n"
                )
        except OSError:
            pass


try:
    gdb.events.gdb_exiting.connect(on_gdb_exiting)
except AttributeError:
    pass  # gdb before 12: damsel ends what is left


def start():
    """The driver's `run`: a failure ends the run and is written down (the
    driver sends gdb's own messages to /dev/null)."""
    resume("run")


def resume(command="continue"):
    """Run or continue the program. A command that fails would end the
    driver at once, with gdb's message in /dev/null; here it is a note and
    the end of the run (`step` sees `failed`)."""
    try:
        gdb.execute(command)
    except gdb.error as error:
        gdb_failed("gdb_command_failed", command, error)


def gdb_failed(kind, command, error):
    state["failed"] = True
    state["reason"] = "gdb_error"
    note(kind, why=clip("%s: %s" % (command, error)))


def step():
    """`_step`, with an exception that is not gdb's own written down as a
    note and the end of the run: the driver would end at once otherwise."""
    try:
        _step()
    except Exception as error:  # noqa: BLE001
        gdb_failed("script_failed", "step", repr(error))
        gdb.set_convenience_variable("damsel_go", 0)


def _step():
    """Called at every stop, and once when the program has exited. Sets
    the gdb variable $damsel_go to 1 while the program is to be
    continued."""
    if state["failed"]:
        gdb.set_convenience_variable("damsel_go", 0)
        return
    inferior = gdb.selected_inferior()
    if not state["started"]:
        state["started"] = True
        emit(event="running", pid=inferior.pid)
    if last_stop["exited"] or inferior.pid == 0:
        gdb.set_convenience_variable("damsel_go", 0)
        return
    if last_stop["exec"]:
        # The same process runs another program: its memory is new.
        forget_process(inferior.pid)
    elif last_stop["fork"]:
        state["forks"] += 1
        if state["forks"] == 1:
            note(
                "child_not_followed",
                pid=inferior.pid,
                why="the program forked; the child is not followed, so a flip in it is not seen (children are ended with the program at the time limit or when damsel is stopped)",
            )
    elif last_stop["catchpoint"]:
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
    last_stop["fork"] = False
    last_stop["exec"] = False
    gdb.set_convenience_variable("damsel_go", 1)


def finish():
    emit(
        event="end",
        reason=state["reason"],
        started=state["started"],
        exit_code=last_stop["code"],
        exit_signal=last_stop["signal"],
        captures=state["captures"],
        bytes=state["bytes"],
        stops=state["stops"],
        unrecognised_stops=state["unrecognised"],
    )
    events.close()
