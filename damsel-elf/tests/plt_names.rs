//! PLT entries of linked ELF64 images named from their imports. The
//! fixtures are real linker output of `fixtures/src/elf-plt.c` (commands
//! in `fixtures/README.md`): `plt_main` calls `printf`, `puts`, `abort`
//! and `exit` through the PLT. Each entry is matched to its import by the
//! GOT slot that its code jumps through and the `JUMP_SLOT` relocation of
//! that slot, not by its position.

use damsel_core::{DecodedInstruction, Reference};
use damsel_elf::{ElfImage, load, load_bytes};
use std::path::PathBuf;

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name)
}

/// The decoded instructions of `plt_main`, annotated as the CLI does.
fn plt_main(image: &ElfImage) -> Vec<DecodedInstruction> {
    let symbol = image
        .symbols
        .iter()
        .find(|s| s.name == "plt_main" && s.defined)
        .expect("plt_main");
    let size = usize::try_from(symbol.size).unwrap();
    let bytes = image.bytes_from_vaddr(symbol.address, size);
    assert_eq!(bytes.len(), size);
    let mut instructions = image.decode(bytes, symbol.address).expect("decodes");
    image.target_names().annotate(&mut instructions);
    instructions
}

/// `(call target, import name)` of each call of `plt_main` that carries
/// a stub reference.
fn named_calls(instructions: &[DecodedInstruction]) -> Vec<(u64, String)> {
    instructions
        .iter()
        .filter_map(|i| {
            let target = i.references.iter().find_map(|r| match r {
                Reference::Call { target } => Some(*target),
                _ => None,
            })?;
            let name = i.references.iter().find_map(|r| match r {
                Reference::Stub {
                    stub_address,
                    name: Some(name),
                    ..
                } if *stub_address == target => Some(name.clone()),
                _ => None,
            })?;
            Some((target, name))
        })
        .collect()
}

fn expect_calls(instructions: &[DecodedInstruction], want: &[(u64, &str)]) {
    let got = named_calls(instructions);
    let want: Vec<(u64, String)> = want.iter().map(|(a, n)| (*a, n.to_string())).collect();
    assert_eq!(got, want);
}

#[test]
fn x86_64_lazy_plt_calls_carry_the_import_name() {
    let image = load(fixture_path("elf-plt-x86_64")).unwrap();
    expect_calls(
        &plt_main(&image),
        &[
            (0x1490, "printf"),
            (0x14a0, "puts"),
            (0x14b0, "abort"),
            (0x14c0, "exit"),
        ],
    );
    // PLT0 jumps through GOT[2], which no relocation names.
    assert_eq!(image.target_names().name_at(0x1480), None);
    assert_eq!(image.target_names().name_at(0x14b0), Some("abort"));
}

#[test]
fn x86_64_ibt_plt_sec_calls_carry_the_import_name() {
    let image = load(fixture_path("elf-plt-x86_64-ibt")).unwrap();
    expect_calls(
        &plt_main(&image),
        &[
            (0x1560, "printf"),
            (0x1570, "puts"),
            (0x1580, "abort"),
            (0x1590, "exit"),
        ],
    );
    // The `.plt` entries of an IBT image (push; jmp PLT0) are not named:
    // nothing calls them and they name no slot.
    for address in [0x1510u64, 0x1520, 0x1530, 0x1540, 0x1550] {
        assert_eq!(image.target_names().name_at(address), None, "{address:#x}");
    }
}

#[test]
fn aarch64_plt_calls_carry_the_import_name() {
    let image = load(fixture_path("elf-plt-aarch64")).unwrap();
    expect_calls(
        &plt_main(&image),
        &[
            (0x104d0, "printf"),
            (0x104e0, "puts"),
            (0x104f0, "abort"),
            (0x10500, "exit"),
        ],
    );
    // PLT0 (32 bytes) is not an import.
    assert_eq!(image.target_names().name_at(0x104b0), None);
}

/// Swapping two relocation records changes the order of `.rela.plt` but
/// not what each slot is bound to; the names follow the slots.
#[test]
fn names_follow_the_got_slot_not_the_relocation_order() {
    let mut bytes = std::fs::read(fixture_path("elf-plt-x86_64")).unwrap();
    // `.rela.plt` is at 0x348 (DT_JMPREL), four 24-byte records.
    let first = 0x348;
    let record = |bytes: &[u8], at: usize| bytes[at..at + 24].to_vec();
    let a = record(&bytes, first);
    let b = record(&bytes, first + 3 * 24);
    bytes[first..first + 24].copy_from_slice(&b);
    bytes[first + 3 * 24..first + 4 * 24].copy_from_slice(&a);
    let image = load_bytes(Some("swapped".to_string()), bytes).unwrap();
    assert_eq!(image.relocations[0].symbol.as_ref().unwrap().name, "exit");
    expect_calls(
        &plt_main(&image),
        &[
            (0x1490, "printf"),
            (0x14a0, "puts"),
            (0x14b0, "abort"),
            (0x14c0, "exit"),
        ],
    );
}

/// A relocation that binds a slot to a different symbol renames the
/// entry; an entry whose slot has no relocation stays unnamed rather
/// than taking a neighbour's name.
#[test]
fn an_entry_without_a_relocation_has_no_name() {
    let mut bytes = std::fs::read(fixture_path("elf-plt-x86_64")).unwrap();
    // Point the first record (printf) at a slot nothing jumps through.
    let first = 0x348;
    bytes[first..first + 8].copy_from_slice(&0x4000u64.to_le_bytes());
    let image = load_bytes(Some("orphan".to_string()), bytes).unwrap();
    let names = image.target_names();
    assert_eq!(names.name_at(0x1490), None);
    assert_eq!(names.name_at(0x14a0), Some("puts"));
}
