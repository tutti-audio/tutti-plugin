//! What a module file is, read from its first bytes: an executable image of this architecture, of
//! another, or not an image at all. A loader's own words cannot say: Windows answers a text file
//! and a library of another architecture alike with `ERROR_BAD_EXE_FORMAT`.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// How many bytes of a file are read: the headers below, and the first entries of a fat Mach-O
/// file's table.
const HEADER: u64 = 4096;

/// A processor architecture, as an image header names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arch {
    X86,
    X86_64,
    Arm,
    Aarch64,
    Riscv64,
    Powerpc64,
    S390x,
    LoongArch64,
    /// Any other machine, by the header's own number.
    Other(u32),
}

impl Arch {
    /// The architecture this build runs on, from `std::env::consts::ARCH`; `None` for one not named
    /// above.
    pub(crate) fn host() -> Option<Arch> {
        match std::env::consts::ARCH {
            "x86" => Some(Arch::X86),
            "x86_64" => Some(Arch::X86_64),
            "arm" => Some(Arch::Arm),
            "aarch64" => Some(Arch::Aarch64),
            "riscv64" => Some(Arch::Riscv64),
            "powerpc64" => Some(Arch::Powerpc64),
            "s390x" => Some(Arch::S390x),
            "loongarch64" => Some(Arch::LoongArch64),
            _ => None,
        }
    }
}

/// What a file's first bytes say it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Image {
    /// Not an ELF, Mach-O or PE image (or a header too short to be one).
    Unrecognized,
    /// An image for another architecture; for a fat Mach-O file, no slice is for this one.
    Foreign,
    /// An image for this architecture, or one whose architecture cannot be compared with this
    /// host's.
    Native,
}

/// The first bytes of the file at `path`.
pub(crate) fn read_header(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(HEADER).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// What `header`, the first bytes of a file, says the file is for a host of architecture `host`
/// (`None`: unknown, so no image is foreign).
pub(crate) fn classify(header: &[u8], host: Option<Arch>) -> Image {
    let archs = elf(header)
        .map(|arch| vec![arch])
        .or_else(|| mach_o(header))
        .or_else(|| pe(header).map(|arch| vec![arch]));
    match archs {
        None => Image::Unrecognized,
        Some(archs) => match host {
            Some(host) if !archs.contains(&host) => Image::Foreign,
            _ => Image::Native,
        },
    }
}

fn u16_at(bytes: &[u8], at: usize, little: bool) -> Option<u16> {
    let raw: [u8; 2] = bytes.get(at..at + 2)?.try_into().ok()?;
    Some(if little {
        u16::from_le_bytes(raw)
    } else {
        u16::from_be_bytes(raw)
    })
}

fn u32_at(bytes: &[u8], at: usize, little: bool) -> Option<u32> {
    let raw: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(if little {
        u32::from_le_bytes(raw)
    } else {
        u32::from_be_bytes(raw)
    })
}

/// An ELF image's machine. Generic ABI, "ELF Header": `e_ident` is 16 bytes, starting with
/// `0x7f 'E' 'L' 'F'`; `e_ident[EI_DATA]` (offset 5) is 1 for little-endian and 2 for big-endian
/// fields; `e_machine`, a 16-bit field, is at offset 18 (after `e_type` at 16). The machine numbers
/// are the registry's (`EM_*`).
fn elf(header: &[u8]) -> Option<Arch> {
    if !header.starts_with(b"\x7fELF") {
        return None;
    }
    let little = match header.get(5)? {
        1 => true,
        2 => false,
        _ => return None,
    };
    Some(match u16_at(header, 18, little)? {
        3 => Arch::X86,           // EM_386
        21 => Arch::Powerpc64,    // EM_PPC64
        22 => Arch::S390x,        // EM_S390
        40 => Arch::Arm,          // EM_ARM
        62 => Arch::X86_64,       // EM_X86_64
        183 => Arch::Aarch64,     // EM_AARCH64
        243 => Arch::Riscv64,     // EM_RISCV
        258 => Arch::LoongArch64, // EM_LOONGARCH
        other => Arch::Other(u32::from(other)),
    })
}

/// A Mach-O file's architectures: one for a thin file, one per slice for a fat one.
/// `<mach-o/loader.h>`: a thin header starts with `magic` (a `u32`) and `cputype` (a `u32` at
/// offset 4); the magic is `0xfeedface` (`MH_MAGIC`, 32-bit) or `0xfeedfacf` (`MH_MAGIC_64`) in the
/// byte order of the file's fields, so the bytes `CE FA ED FE` and `CF FA ED FE` are little-endian
/// files and `FE ED FA CE` and `FE ED FA CF` big-endian ones. `<mach-o/fat.h>`: a fat file is
/// big-endian, starts with `FAT_MAGIC` `0xcafebabe` (or `FAT_MAGIC_64` `0xcafebabf`) and
/// `nfat_arch` at offset 4, followed by that many `fat_arch` records of 20 bytes (32 for the 64-bit
/// form), each starting with its slice's `cputype`. A Java class file starts with the same
/// `0xcafebabe`, with a version number where `nfat_arch` is: a count over 20 is not a fat file.
/// `<mach/machine.h>`: `CPU_TYPE_X86` 7, `CPU_TYPE_ARM` 12, and `CPU_ARCH_ABI64` (`0x01000000`) is
/// or-ed in for the 64-bit forms.
fn mach_o(header: &[u8]) -> Option<Vec<Arch>> {
    let magic = header.get(..4)?;
    let thin = |little: bool| Some(vec![mach_cpu(u32_at(header, 4, little)?)]);
    match magic {
        [0xCE | 0xCF, 0xFA, 0xED, 0xFE] => thin(true),
        [0xFE, 0xED, 0xFA, 0xCE | 0xCF] => thin(false),
        [0xCA, 0xFE, 0xBA, 0xBE | 0xBF] => {
            let wide = magic[3] == 0xBF;
            let count = usize::try_from(u32_at(header, 4, false)?).ok()?;
            if count == 0 || count > 20 {
                return None;
            }
            let size = if wide { 32 } else { 20 };
            // The slices whose records are in the bytes read.
            let archs: Vec<Arch> = (0..count)
                .map_while(|slice| u32_at(header, 8 + slice * size, false))
                .map(mach_cpu)
                .collect();
            (!archs.is_empty()).then_some(archs)
        }
        _ => None,
    }
}

fn mach_cpu(cpu_type: u32) -> Arch {
    match cpu_type {
        7 => Arch::X86,               // CPU_TYPE_X86
        0x0100_0007 => Arch::X86_64,  // CPU_TYPE_X86_64
        12 => Arch::Arm,              // CPU_TYPE_ARM
        0x0100_000C => Arch::Aarch64, // CPU_TYPE_ARM64
        other => Arch::Other(other),
    }
}

/// A PE image's machine. PE format, "MS-DOS Stub" and "COFF File Header": the file starts with
/// `MZ`; the 32-bit little-endian offset of the PE header is at 0x3C (`e_lfanew`); there the
/// signature `PE\0\0` is followed by the COFF header, whose first field is the 16-bit `Machine`.
/// `IMAGE_FILE_MACHINE_I386` 0x14c, `_AMD64` 0x8664, `_ARMNT` 0x1c4, `_ARM64` 0xaa64, and `_ARM64X`
/// 0xa64e, a library that loads as ARM64 or as ARM64EC, is read as ARM64.
fn pe(header: &[u8]) -> Option<Arch> {
    if !header.starts_with(b"MZ") {
        return None;
    }
    let at = usize::try_from(u32_at(header, 0x3C, true)?).ok()?;
    if header.get(at..at.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    Some(match u16_at(header, at + 4, true)? {
        0x014C => Arch::X86,
        0x8664 => Arch::X86_64,
        0x01C4 => Arch::Arm,
        0xAA64 | 0xA64E => Arch::Aarch64,
        other => Arch::Other(u32::from(other)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elf_header(little: bool, machine: u16) -> Vec<u8> {
        let mut bytes = b"\x7fELF".to_vec();
        bytes.extend([2, if little { 1 } else { 2 }, 1]);
        bytes.resize(16, 0);
        bytes.extend([2, 0]); // e_type
        bytes.extend(if little {
            machine.to_le_bytes()
        } else {
            machine.to_be_bytes()
        });
        bytes.resize(64, 0);
        bytes
    }

    fn thin(magic: [u8; 4], little: bool, cpu: u32) -> Vec<u8> {
        let mut bytes = magic.to_vec();
        bytes.extend(if little {
            cpu.to_le_bytes()
        } else {
            cpu.to_be_bytes()
        });
        bytes.resize(32, 0);
        bytes
    }

    fn fat(wide: bool, cpus: &[u32]) -> Vec<u8> {
        let mut bytes = vec![0xCA, 0xFE, 0xBA, if wide { 0xBF } else { 0xBE }];
        bytes.extend(u32::try_from(cpus.len()).unwrap().to_be_bytes());
        for cpu in cpus {
            let mut record = cpu.to_be_bytes().to_vec();
            record.resize(if wide { 32 } else { 20 }, 0);
            bytes.extend(record);
        }
        bytes
    }

    fn pe_header(machine: u16, at: u32) -> Vec<u8> {
        let mut bytes = b"MZ".to_vec();
        bytes.resize(0x3C, 0);
        bytes.extend(at.to_le_bytes());
        bytes.resize(at as usize, 0);
        bytes.extend(b"PE\0\0");
        bytes.extend(machine.to_le_bytes());
        bytes.resize(bytes.len() + 18, 0);
        bytes
    }

    const X86_64: Option<Arch> = Some(Arch::X86_64);
    const AARCH64: Option<Arch> = Some(Arch::Aarch64);

    #[test]
    fn an_elf_image_is_judged_by_its_machine_in_either_byte_order() {
        assert_eq!(classify(&elf_header(true, 62), X86_64), Image::Native);
        assert_eq!(classify(&elf_header(true, 183), X86_64), Image::Foreign);
        assert_eq!(classify(&elf_header(true, 183), AARCH64), Image::Native);
        assert_eq!(classify(&elf_header(true, 3), X86_64), Image::Foreign);
        assert_eq!(classify(&elf_header(true, 40), AARCH64), Image::Foreign);
        assert_eq!(
            classify(&elf_header(true, 243), Some(Arch::Riscv64)),
            Image::Native
        );
        // Big-endian fields are read as big-endian.
        assert_eq!(
            classify(&elf_header(false, 21), Some(Arch::Powerpc64)),
            Image::Native
        );
        assert_eq!(classify(&elf_header(false, 21), X86_64), Image::Foreign);
        assert_eq!(classify(&elf_header(false, 62), X86_64), Image::Native);
        assert_eq!(classify(&elf_header(true, 9999), X86_64), Image::Foreign);
    }

    #[test]
    fn a_thin_mach_o_image_is_judged_by_its_cpu_type_in_either_byte_order() {
        let arm64 = 0x0100_000C;
        let x86_64 = 0x0100_0007;
        assert_eq!(
            classify(&thin([0xCF, 0xFA, 0xED, 0xFE], true, arm64), AARCH64),
            Image::Native
        );
        assert_eq!(
            classify(&thin([0xCF, 0xFA, 0xED, 0xFE], true, x86_64), AARCH64),
            Image::Foreign
        );
        assert_eq!(
            classify(&thin([0xCF, 0xFA, 0xED, 0xFE], true, x86_64), X86_64),
            Image::Native
        );
        assert_eq!(
            classify(&thin([0xCE, 0xFA, 0xED, 0xFE], true, 7), X86_64),
            Image::Foreign
        );
        assert_eq!(
            classify(&thin([0xFE, 0xED, 0xFA, 0xCF], false, arm64), AARCH64),
            Image::Native
        );
        assert_eq!(
            classify(&thin([0xFE, 0xED, 0xFA, 0xCE], false, 12), AARCH64),
            Image::Foreign
        );
    }

    #[test]
    fn a_fat_mach_o_image_is_native_when_any_slice_is() {
        let (arm64, x86_64) = (0x0100_000C, 0x0100_0007);
        assert_eq!(
            classify(&fat(false, &[x86_64, arm64]), AARCH64),
            Image::Native
        );
        assert_eq!(
            classify(&fat(false, &[x86_64, arm64]), X86_64),
            Image::Native
        );
        assert_eq!(classify(&fat(false, &[x86_64]), AARCH64), Image::Foreign);
        assert_eq!(classify(&fat(false, &[arm64]), X86_64), Image::Foreign);
        assert_eq!(
            classify(&fat(true, &[x86_64, arm64]), AARCH64),
            Image::Native
        );
        assert_eq!(classify(&fat(true, &[x86_64]), AARCH64), Image::Foreign);
    }

    #[test]
    fn a_java_class_file_is_not_a_fat_mach_o_image() {
        // `CAFEBABE`, minor version 0, major version 52.
        assert_eq!(
            classify(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 52, 0, 0], X86_64),
            Image::Unrecognized
        );
    }

    #[test]
    fn a_pe_image_is_judged_by_its_machine() {
        assert_eq!(classify(&pe_header(0x8664, 0x80), X86_64), Image::Native);
        assert_eq!(classify(&pe_header(0xAA64, 0x80), X86_64), Image::Foreign);
        assert_eq!(classify(&pe_header(0xAA64, 0x100), AARCH64), Image::Native);
        assert_eq!(classify(&pe_header(0xA64E, 0x80), AARCH64), Image::Native);
        assert_eq!(classify(&pe_header(0x014C, 0x80), X86_64), Image::Foreign);
        assert_eq!(classify(&pe_header(0x01C4, 0x80), AARCH64), Image::Foreign);
    }

    #[test]
    fn what_is_not_an_image_is_not_one_on_any_host() {
        let mz_without_pe = {
            let mut bytes = pe_header(0x8664, 0x80);
            bytes[0x80] = b'X';
            bytes
        };
        let pe_beyond_the_bytes = {
            let mut bytes = b"MZ".to_vec();
            bytes.resize(0x3C, 0);
            bytes.extend(1_000_000u32.to_le_bytes());
            bytes
        };
        for bytes in [
            &b""[..],
            b"not an ELF, Mach-O or PE file",
            b"\x7fELF",
            b"\x7fELF\x02\x03\x01",
            &elf_header(true, 62)[..17],
            b"#!/bin/sh\n",
            b"MZ",
            &mz_without_pe,
            &pe_beyond_the_bytes,
            &[0xCF, 0xFA, 0xED, 0xFE],
            &fat(false, &[])[..],
        ] {
            for host in [X86_64, AARCH64, None] {
                assert_eq!(classify(bytes, host), Image::Unrecognized, "{bytes:?}");
            }
        }
    }

    #[test]
    fn an_image_is_never_foreign_to_a_host_that_has_no_name() {
        assert_eq!(classify(&elf_header(true, 183), None), Image::Native);
        assert_eq!(classify(&pe_header(0x8664, 0x80), None), Image::Native);
    }

    #[test]
    fn the_first_bytes_of_a_file_are_read_up_to_a_bound() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("big");
        std::fs::write(&path, vec![7u8; 10_000]).unwrap();
        assert_eq!(read_header(&path).unwrap().len(), 4096);
        assert_eq!(
            read_header(&tmp.path().join("none")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}
