//! Reader for the SMBIOS tables of the firmware (mainboard, BIOS and memory
//! modules), as Windows returns them from `GetSystemFirmwareTable("RSMB")`.
//! On Linux the same values come from `/sys` and udev instead.
#![cfg_attr(unix, allow(dead_code))]

use super::Module;

/// A structure of the table: type, formatted bytes and its strings.
struct Structure<'a> {
    kind: u8,
    data: &'a [u8],
    strings: Vec<String>,
}

impl Structure<'_> {
    fn byte(&self, offset: usize) -> Option<u8> {
        self.data.get(offset).copied()
    }

    fn word(&self, offset: usize) -> Option<u16> {
        Some(u16::from_le_bytes([
            *self.data.get(offset)?,
            *self.data.get(offset + 1)?,
        ]))
    }

    fn dword(&self, offset: usize) -> Option<u32> {
        Some(u32::from_le_bytes(
            self.data.get(offset..offset + 4)?.try_into().ok()?,
        ))
    }

    /// The string a byte at `offset` refers to (1-based, 0 is none).
    fn string(&self, offset: usize) -> Option<String> {
        let n = self.byte(offset)? as usize;
        let s = self.strings.get(n.checked_sub(1)?)?.trim().to_string();
        let lower = s.to_ascii_lowercase();
        let placeholder = s.is_empty()
            || matches!(
                lower.as_str(),
                "not specified" | "to be filled by o.e.m." | "default string" | "unknown"
            );
        (!placeholder).then_some(s)
    }
}

/// Splits the table data into structures; stops at the end marker or at
/// broken data.
fn structures(table: &[u8]) -> Vec<Structure<'_>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos + 4 <= table.len() {
        let kind = table[pos];
        let len = table[pos + 1] as usize;
        if len < 4 || pos + len > table.len() {
            break;
        }
        let data = &table[pos..pos + len];
        // Strings follow, each ended by NUL, the list ended by another NUL.
        let mut end = pos + len;
        let mut strings = Vec::new();
        loop {
            let start = end;
            while end < table.len() && table[end] != 0 {
                end += 1;
            }
            if end >= table.len() {
                return out;
            }
            if end == start {
                end += 1;
                if strings.is_empty() {
                    // No strings: the structure ends with two NUL bytes.
                    end += usize::from(table.get(end) == Some(&0));
                }
                break;
            }
            strings.push(String::from_utf8_lossy(&table[start..end]).into_owned());
            end += 1;
        }
        out.push(Structure {
            kind,
            data,
            strings,
        });
        if kind == 127 {
            break;
        }
        pos = end;
    }
    out
}

/// `(key, value)` of mainboard and BIOS.
pub fn board(table: &[u8]) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for s in structures(table) {
        match s.kind {
            2 => {
                out.extend(s.string(4).map(|v| ("board_vendor", v)));
                out.extend(s.string(5).map(|v| ("board", v)));
            }
            0 => {
                out.extend(s.string(5).map(|v| ("bios", v)));
                out.extend(s.string(8).map(|v| ("bios_date", v)));
            }
            _ => {}
        }
    }
    out
}

fn memory_type(code: u8) -> Option<&'static str> {
    Some(match code {
        0x12 => "DDR",
        0x13 => "DDR2",
        0x18 => "DDR3",
        0x1A => "DDR4",
        0x1B => "LPDDR",
        0x1C => "LPDDR2",
        0x1D => "LPDDR3",
        0x1E => "LPDDR4",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        _ => return None,
    })
}

/// Memory devices (type 17); empty slots have size 0.
pub fn memory(table: &[u8]) -> Vec<Module> {
    structures(table)
        .into_iter()
        .filter(|s| s.kind == 17)
        .map(|s| {
            let size = match s.word(0x0C) {
                None | Some(0) | Some(0xFFFF) => 0,
                // The real size is in the extended field, in MiB.
                Some(0x7FFF) => u64::from(s.dword(0x1C).unwrap_or(0) & 0x7FFF_FFFF) << 20,
                Some(v) if v & 0x8000 != 0 => u64::from(v & 0x7FFF) << 10,
                Some(v) => u64::from(v) << 20,
            };
            let speed = |offset| s.word(offset).filter(|v| *v != 0 && *v != 0xFFFF);
            Module {
                slot: s.string(0x10).unwrap_or_else(|| "Slot".into()),
                size,
                kind: s.byte(0x12).and_then(memory_type).map(str::to_string),
                speed_mts: speed(0x20).or_else(|| speed(0x15)).map(u64::from),
                vendor: s.string(0x17),
                part: s.string(0x1A),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One structure: formatted bytes (type and length set here) and strings.
    fn structure(kind: u8, mut data: Vec<u8>, strings: &[&str]) -> Vec<u8> {
        data[0] = kind;
        data[1] = data.len() as u8;
        let mut out = data;
        if strings.is_empty() {
            out.extend([0, 0]);
        }
        for s in strings {
            out.extend(s.as_bytes());
            out.push(0);
        }
        if !strings.is_empty() {
            out.push(0);
        }
        out
    }

    fn memory_device(size: u16, kind: u8, speed: u16, configured: u16) -> Vec<u8> {
        let mut d = vec![0u8; 0x22];
        d[0x0C..0x0E].copy_from_slice(&size.to_le_bytes());
        d[0x10] = 1; // locator
        d[0x12] = kind;
        d[0x15..0x17].copy_from_slice(&speed.to_le_bytes());
        d[0x17] = 2; // manufacturer
        d[0x1A] = 3; // part number
        d[0x20..0x22].copy_from_slice(&configured.to_le_bytes());
        d
    }

    #[test]
    fn reads_board_bios_and_memory_modules() {
        let mut table = Vec::new();
        let mut bios = vec![0u8; 0x12];
        bios[5] = 1;
        bios[8] = 2;
        table.extend(structure(0, bios, &["A.M0", "08/05/2025"]));
        let mut board_data = vec![0u8; 0x08];
        board_data[4] = 1;
        board_data[5] = 2;
        table.extend(structure(2, board_data, &["MSI", "MAG Z690 TORPEDO"]));
        table.extend(structure(
            17,
            memory_device(16384, 0x22, 6000, 5600),
            &["DIMMA2", "G Skill Intl", "F5-5600J3636C16G"],
        ));
        table.extend(structure(
            17,
            memory_device(0, 0x02, 0, 0),
            &["DIMMA1", "Not Specified", ""],
        ));
        table.extend(structure(127, vec![0u8; 4], &[]));

        let pairs = board(&table);
        let pairs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        assert_eq!(
            pairs,
            [
                ("bios", "A.M0"),
                ("bios_date", "08/05/2025"),
                ("board_vendor", "MSI"),
                ("board", "MAG Z690 TORPEDO"),
            ]
        );
        let m = memory(&table);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].size, 16 << 30);
        assert_eq!(m[0].kind.as_deref(), Some("DDR5"));
        assert_eq!(m[0].speed_mts, Some(5600));
        assert_eq!(m[0].vendor.as_deref(), Some("G Skill Intl"));
        assert_eq!((m[1].size, m[1].vendor.as_deref()), (0, None));
    }

    #[test]
    fn broken_tables_end_the_reading() {
        assert!(memory(&[17, 200, 0, 0]).is_empty());
        assert!(memory(&[]).is_empty());
        let mut d = memory_device(0x7FFF, 0x1A, 3200, 0);
        d.resize(0x22, 0);
        let mut ext = vec![0u8; 0x24];
        ext[..0x22].copy_from_slice(&d);
        ext[0x1C..0x20].copy_from_slice(&65536u32.to_le_bytes());
        let table = structure(17, ext, &["A", "B", "C"]);
        assert_eq!(memory(&table)[0].size, 64 << 30);
    }
}
