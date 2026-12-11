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
#   personality              READ_IMPLIES_EXEC (noted, not captured)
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
# killed) every process below it is ended too.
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
PAGE = os.sysconf("SC_PAGE_SIZE")

PROT_WRITE = 2
PROT_EXEC = 4
MAP_SHARED = 1
MAP_ANONYMOUS = 0x20
READ_IMPLIES_EXEC = 0x0400000

SYSCALLS = ["mprotect", "pkey_mprotect", "mmap", "mremap", "personality"]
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
    },
    "aarch64": {
        222: "mmap",
        226: "mprotect",
        216: "mremap",
        288: "pkey_mprotect",
        92: "personality",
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
    "forks": 0,
}
last_stop = {"catchpoint": False, "fork": False, "exited": False, "code": None}
# Ranges of memory that were writable at some point, by process: sorted
# (start, end) pairs, kept to MAX_EVER_RANGES.
ever_writable = {}
fork_points = set()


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
    number of unreadable bytes. A page that cannot be read (past the end
    of a file, say) ends a run and does not drop the others."""
    try:
        return [(start, bytes(inferior.read_memory(start, want)))], 0
    except gdb.MemoryError:
        pass
    runs = []
    current = None
    missing = 0
    for address in range(start, start + want, PAGE):
        try:
            page = bytes(inferior.read_memory(address, PAGE))
        except gdb.MemoryError:
            missing += PAGE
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
        if missing:
            note(
                "capture_left_out",
                address=start,
                size=missing,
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


def finish_call(key, pending, frame, inferior, thread):
    """The stop where a call that was seen to begin has returned."""
    result = signed(register(frame, "rax" if arch == "i386:x86-64" else "x0"))
    failed = -4096 < result < 0
    syscall = pending["syscall"]
    if syscall == "mmap":
        if failed:
            return None
        if pending["prot"] & PROT_WRITE:
            remember_writable(inferior.pid, result & 0xFFFFFFFFFFFFFFFF, pending["size"])
        if not (pending["prot"] & PROT_WRITE and pending["prot"] & PROT_EXEC):
            return None
        address = result & 0xFFFFFFFFFFFFFFFF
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
    # mprotect, pkey_mprotect, mremap: judge the captures made at the entry.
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
        if prot & PROT_WRITE and args[1] > 0:
            anonymous = bool(flags & MAP_ANONYMOUS)
            if flags & MAP_SHARED and not anonymous and fd >= 0:
                memory_file_note(inferior, thread, fd)
            keep_pending(
                key,
                {
                    "syscall": "mmap",
                    "size": args[1],
                    "prot": prot,
                    "anonymous": anonymous,
                },
            )
        return
    maps = read_maps(inferior.pid)
    if maps is None:
        note("maps_unreadable", syscall=syscall, pid=inferior.pid)
        return
    found = classify(syscall, args, maps, inferior.pid)
    hit = None
    made = []
    if found is not None and found[1]:
        kind_name, runs, prot = found
        hit, made = capture(syscall, kind_name, runs, prot, thread, maps)
    prot = args[2] & 0xFFFFFFFF if syscall != "mremap" else None
    if syscall != "mremap" and prot & PROT_WRITE:
        remember_writable(inferior.pid, args[0], args[1])
    if made:
        keep_pending(
            key,
            {
                "syscall": syscall,
                "captures": made,
                "verify": syscall != "mremap" and not prot & PROT_WRITE,
            },
        )
    return hit


def stop_catching(reason, **fields):
    state["reason"] = "limit"
    note("limit_reached", limit=reason, **fields)
    for point in list(gdb.breakpoints() or []):
        point.delete()


def processes_below(root):
    """The pids of the processes below `root`, by their parents in /proc."""
    children = {}
    try:
        names = os.listdir("/proc")
    except OSError:
        return []
    for name in names[:50000]:
        if not name.isdigit():
            continue
        try:
            with open("/proc/%s/stat" % name, "rb") as handle:
                stat = handle.read(4096).decode("utf-8", "replace")
        except OSError:
            continue
        fields = stat[stat.rfind(")") + 1 :].split()
        if len(fields) > 1 and fields[1].isdigit():
            children.setdefault(int(fields[1]), []).append(int(name))
    found = []
    queue = [root]
    while queue and len(found) < MAX_PENDING:
        for pid in children.get(queue.pop(), []):
            found.append(pid)
            queue.append(pid)
    return found


def on_gdb_exiting(event):
    """gdb is ending (it was asked to, or damsel was): what the program
    started goes with it."""
    for pid in processes_below(os.getpid()):
        try:
            os.kill(pid, 9)
        except OSError:
            pass


try:
    gdb.events.gdb_exiting.connect(on_gdb_exiting)
except AttributeError:
    pass  # gdb before 12: damsel ends what is left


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
    if last_stop["fork"]:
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
