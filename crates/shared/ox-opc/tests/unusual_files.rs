//! Zip files that are damaged, or unusual but valid. The zip is written by hand, so that it can
//! be wrong on purpose.

use ox_opc::Package;

struct Entry<'a> {
    name: &'a str,
    data: &'a [u8],
    extra: &'a [u8],
    /// Bit 0: the entry is encrypted.
    flags: u16,
    /// The sizes the zip claims, if it lies: in the file, and after inflating.
    packed: Option<u32>,
    size: Option<u32>,
    /// Damage the signature of the local header.
    damaged: bool,
}

const fn entry<'a>(name: &'a str, data: &'a [u8]) -> Entry<'a> {
    Entry {
        name,
        data,
        extra: b"",
        flags: 0,
        packed: None,
        size: None,
        damaged: false,
    }
}

const TYPES: Entry = entry("[Content_Types].xml", b"<Types/>");

fn zip(entries: &[Entry]) -> Vec<u8> {
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for e in entries {
        let offset = out.len() as u32;
        let len = e.data.len() as u32;
        // Version, flags, method, time, date, then checksum, sizes and lengths.
        let mut fields = vec![20, 0];
        fields.extend(e.flags.to_le_bytes());
        fields.extend([0, 0, 0, 0, 0x21, 0x5C]);
        fields.extend(crc32(e.data).to_le_bytes());
        fields.extend(e.packed.unwrap_or(len).to_le_bytes());
        fields.extend(e.size.unwrap_or(len).to_le_bytes());
        fields.extend((e.name.len() as u16).to_le_bytes());
        fields.extend((e.extra.len() as u16).to_le_bytes());

        out.extend(if e.damaged { b"PK\0\0" } else { b"PK\x03\x04" });
        out.extend(&fields);
        out.extend([e.name.as_bytes(), e.extra, e.data].concat());

        central.extend(b"PK\x01\x02\x14\0");
        central.extend(&fields);
        central.extend([0; 10]); // comment length, disk, attributes
        central.extend(offset.to_le_bytes());
        central.extend([e.name.as_bytes(), e.extra].concat());
    }
    let start = out.len() as u32;
    let count = (entries.len() as u16).to_le_bytes();
    out.extend(&central);
    out.extend([&b"PK\x05\x06\0\0\0\0"[..], &count, &count].concat());
    out.extend((central.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0, 0]);
    out
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |crc, b| {
        (0..8).fold(crc ^ u32::from(*b), |c, _| {
            (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg())
        })
    })
}

#[test]
fn a_sound_package_is_saved_whole() {
    let mut p = Package::from_bytes(zip(&[TYPES, entry("a.xml", b"<a/>")])).unwrap();
    let mut saved = Package::from_bytes(p.to_bytes(&[]).unwrap()).unwrap();
    assert_eq!(saved.read_part("/a.xml").unwrap(), b"<a/>");
}

/// Info-ZIP stores the owner of a file in an extra field that the zip crate treats as reserved.
#[test]
fn a_zip_with_owner_fields_can_be_saved() {
    // 0x7875, 11 bytes: version 1, then a 4-byte user id and a 4-byte group id.
    let extra = b"ux\x0b\0\x01\x04\xe8\x03\0\0\x04\xe8\x03\0\0";
    let owned = Entry {
        extra,
        ..entry("a.xml", b"<a/>")
    };
    let mut p = Package::from_bytes(zip(&[TYPES, owned])).unwrap();
    let mut saved = Package::from_bytes(p.to_bytes(&[]).unwrap()).unwrap();
    assert_eq!(saved.read_part("/a.xml").unwrap(), b"<a/>");
}

/// The size in the zip is only a claim: reading must not reserve 4 GB for four bytes.
#[test]
fn a_part_that_claims_4_gb_is_refused() {
    let liar = Entry {
        size: Some(u32::MAX - 1),
        ..entry("a.xml", b"<a/>")
    };
    let mut p = Package::from_bytes(zip(&[TYPES, liar])).unwrap();
    let e = p.read_part("/a.xml").unwrap_err().to_string();
    assert!(e.contains("too large"), "{e}");
}

/// Saving copies every entry, so a damaged one has to stop the opening, not the saving.
#[test]
fn a_damaged_entry_stops_the_opening() {
    let damaged = Entry {
        damaged: true,
        ..entry("a.xml", b"<a/>")
    };
    assert!(Package::from_bytes(zip(&[TYPES, damaged])).is_err());
}

/// Some programs store part names with a slash in front. Saving wrote such a part twice.
#[test]
fn a_part_stored_with_a_slash_is_replaced() {
    let mut p = Package::from_bytes(zip(&[TYPES, entry("/d.xml", b"<old/>")])).unwrap();
    let bytes = p.to_bytes(&[("/d.xml", b"<new/>")]).unwrap();
    let names = bytes
        .windows(10)
        .filter(|w| w.starts_with(b"PK\x01\x02"))
        .count();
    assert_eq!(names, 2, "the part is there twice");
    assert_eq!(
        Package::from_bytes(bytes)
            .unwrap()
            .read_part("/d.xml")
            .unwrap(),
        b"<new/>"
    );
}

/// An entry that claims more bytes than the file has left.
#[test]
fn a_cut_off_entry_stops_the_opening() {
    let cut = Entry {
        packed: Some(1 << 20),
        ..entry("a.xml", b"<a/>")
    };
    assert!(Package::from_bytes(zip(&[TYPES, cut])).is_err());
}

/// Saving dropped the mark of an encrypted entry, but not the encryption.
#[test]
fn an_encrypted_entry_stops_the_opening() {
    let secret = Entry {
        flags: 1,
        ..entry("a.xml", b"0123456789ab<a/>")
    };
    assert!(Package::from_bytes(zip(&[TYPES, secret])).is_err());
}

#[test]
fn content_types_with_another_root_are_refused() {
    for (types, sound) in [("<Types/>", true), ("<b/>", false), ("<Types/><b/>", false)] {
        let file = zip(&[entry("[Content_Types].xml", types.as_bytes())]);
        assert_eq!(Package::from_bytes(file).is_ok(), sound, "{types}");
    }
}
