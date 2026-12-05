//! Register names and the way they overlap.
//!
//! The IR names a register by the view an instruction used: `w0` and `x0`
//! on arm64, `al`, `ax`, `eax` and `rax` on x86_64. One register has one
//! canonical name, and each view is a bit range of it. The emulator and
//! the block simplifier read the same table, so they cannot disagree
//! about which names share bits.
//!
//! Writes: a 32-bit write (`w0`, `eax`, `r8d`) clears the bits above it;
//! a write of 16 or 8 bits (`ax`, `al`, `ah`, `r8w`, `r8b`) keeps the
//! rest of the register.

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Register {
    /// `xzr`, `wzr`: reads give 0, writes are discarded.
    Zero,
    View(View),
    /// Any other name: flags, vector registers, the lift's temporaries.
    /// Each name stands alone.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct View {
    /// The name of the whole register.
    pub canonical: String,
    /// Lowest bit of the view (8 for `ah`).
    pub shift: u32,
    pub bits: u32,
    /// Whether a write clears every bit above the view.
    pub zero_extends: bool,
    /// False for the stack pointer, which a pass must not reason about.
    pub tracked: bool,
}

impl View {
    pub fn mask(&self) -> u64 {
        if self.bits >= 64 {
            u64::MAX
        } else {
            (1u64 << self.bits) - 1
        }
    }

    /// The bits a read of the view sees, as a range of the register.
    pub fn read_range(&self) -> (u32, u32) {
        (self.shift, self.shift + self.bits)
    }

    /// The bits a write of the view sets, including the ones it clears.
    pub fn written_range(&self) -> (u32, u32) {
        if self.zero_extends {
            (0, 64)
        } else {
            self.read_range()
        }
    }

    /// Whether a write of `self` sets every bit that a write of `other`
    /// sets.
    pub fn write_covers(&self, other: &View) -> bool {
        let (low, high) = self.written_range();
        let (other_low, other_high) = other.written_range();
        self.canonical == other.canonical && low <= other_low && other_high <= high
    }

    /// Whether a write of `self` changes a bit that `other` reads.
    pub fn write_touches(&self, other: &View) -> bool {
        let (low, high) = self.written_range();
        let (other_low, other_high) = other.read_range();
        self.canonical == other.canonical && low < other_high && other_low < high
    }

    /// The view's value inside a whole-register value.
    pub fn extract(&self, full: u64) -> u64 {
        (full >> self.shift) & self.mask()
    }

    /// The whole register after a write of `value` (already masked to the
    /// view) when it held `old` before.
    pub fn insert(&self, old: u64, value: u64) -> u64 {
        if self.zero_extends {
            value
        } else {
            (old & !(self.mask() << self.shift)) | (value << self.shift)
        }
    }
}

fn numbered(name: &str, prefix: char) -> Option<u32> {
    let digits = name.strip_prefix(prefix)?;
    if digits.is_empty() || digits.len() > 2 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn view(canonical: &str, shift: u32, bits: u32, zero_extends: bool, tracked: bool) -> Register {
    Register::View(View {
        canonical: canonical.to_string(),
        shift,
        bits,
        zero_extends,
        tracked,
    })
}

/// (64-bit, 32-bit, 16-bit, low 8-bit, high 8-bit) names of the legacy
/// x86_64 registers.
const LEGACY: [(&str, &str, &str, &str, &str); 6] = [
    ("rax", "eax", "ax", "al", "ah"),
    ("rbx", "ebx", "bx", "bl", "bh"),
    ("rcx", "ecx", "cx", "cl", "ch"),
    ("rdx", "edx", "dx", "dl", "dh"),
    ("rsi", "esi", "si", "sil", ""),
    ("rdi", "edi", "di", "dil", ""),
];

pub(crate) fn classify(name: &str) -> Register {
    match name {
        "xzr" | "wzr" => return Register::Zero,
        // The stack pointer of both architectures. A pass does not track it.
        "sp" | "rsp" | "x31" => return view("sp", 0, 64, false, false),
        "wsp" | "esp" | "w31" => return view("sp", 0, 32, true, false),
        "spl" => return view("sp", 0, 8, false, false),
        "fp" => return view("x29", 0, 64, false, true),
        "lr" => return view("x30", 0, 64, false, true),
        "rbp" => return view("rbp", 0, 64, false, true),
        "ebp" => return view("rbp", 0, 32, true, true),
        "bp" => return view("rbp", 0, 16, false, true),
        "bpl" => return view("rbp", 0, 8, false, true),
        _ => {}
    }
    if let Some(n) = numbered(name, 'x').filter(|n| *n <= 30) {
        return view(&format!("x{n}"), 0, 64, false, true);
    }
    if let Some(n) = numbered(name, 'w').filter(|n| *n <= 30) {
        return view(&format!("x{n}"), 0, 32, true, true);
    }
    for (wide, dword, word, low, high) in LEGACY {
        let (shift, bits, zero_extends) = match name {
            _ if name == wide => (0, 64, false),
            _ if name == dword => (0, 32, true),
            _ if name == word => (0, 16, false),
            _ if name == low => (0, 8, false),
            _ if !high.is_empty() && name == high => (8, 8, false),
            _ => continue,
        };
        return view(wide, shift, bits, zero_extends, true);
    }
    if let Some(rest) = name.strip_prefix('r') {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if let Ok(number) = rest[..digits].parse::<u32>()
            && (8..=15).contains(&number)
            && digits <= 2
        {
            let canonical = format!("r{number}");
            return match &rest[digits..] {
                "" => view(&canonical, 0, 64, false, true),
                "d" => view(&canonical, 0, 32, true, true),
                "w" => view(&canonical, 0, 16, false, true),
                "b" => view(&canonical, 0, 8, false, true),
                _ => Register::Other,
            };
        }
    }
    Register::Other
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(name: &str) -> View {
        match classify(name) {
            Register::View(view) => view,
            other => panic!("{name}: {other:?}"),
        }
    }

    #[test]
    fn views_of_one_register_share_a_canonical_name() {
        for group in [
            &["x9", "w9"][..],
            &["fp", "x29", "w29"],
            &["lr", "x30", "w30"],
            &["rax", "eax", "ax", "al", "ah"],
            &["rsi", "esi", "si", "sil"],
            &["rbp", "ebp", "bp", "bpl"],
            &["r8", "r8d", "r8w", "r8b"],
            &["sp", "rsp", "esp", "wsp", "spl"],
        ] {
            let canonical = v(group[0]).canonical;
            assert!(group.iter().all(|name| v(name).canonical == canonical));
        }
        assert_ne!(v("rax").canonical, v("rbx").canonical);
        assert_ne!(v("x1").canonical, v("x10").canonical);
        assert_ne!(v("r8").canonical, v("r9").canonical);
    }

    #[test]
    fn widths_and_extension() {
        assert_eq!((v("w3").bits, v("w3").zero_extends), (32, true));
        assert_eq!((v("eax").bits, v("eax").zero_extends), (32, true));
        assert_eq!((v("r11d").bits, v("r11d").zero_extends), (32, true));
        for narrow in ["ax", "al", "ah", "r8w", "r8b", "bp", "sil"] {
            assert!(!v(narrow).zero_extends, "{narrow}");
        }
        assert_eq!((v("ah").shift, v("ah").bits), (8, 8));
        assert!(!v("sp").tracked && !v("esp").tracked && v("x1").tracked);
    }

    #[test]
    fn names_that_are_not_general_registers_stand_alone() {
        for name in [
            "flags", "xmm0", "v0", "d0", "s1", "q2", "_mem", "_tmp", "x32", "w99", "r16", "r8x",
            "rip", "", "x", "fs",
        ] {
            assert_eq!(classify(name), Register::Other, "{name}");
        }
        assert_eq!(classify("xzr"), Register::Zero);
        assert_eq!(classify("wzr"), Register::Zero);
    }

    #[test]
    fn cover_and_touch() {
        assert!(v("eax").write_covers(&v("rax")), "eax write clears rax");
        assert!(v("rax").write_covers(&v("al")));
        assert!(!v("al").write_covers(&v("rax")));
        assert!(v("ax").write_covers(&v("ah")), "ax covers ah");
        assert!(!v("al").write_covers(&v("ah")));
        assert!(v("al").write_touches(&v("ax")));
        assert!(!v("al").write_touches(&v("ah")));
        assert!(v("w1").write_touches(&v("x1")));
        assert!(!v("w1").write_touches(&v("x2")));
        assert_eq!(v("ah").extract(0x1234), 0x12);
        assert_eq!(v("ah").insert(0xffff_ffff, 0x00), 0xffff_00ff);
        assert_eq!(v("w1").insert(u64::MAX, 7), 7);
    }
}
