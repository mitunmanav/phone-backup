//! Damaged and made-up HEIC photos, built from the parts of `two-colors.heic`, and what the
//! decoder the app uses does with each: an error, never a panic or a crash.

use super::decoder;

const TWO_COLORS: &[u8] = include_bytes!("../../../tests/it/data/two-colors.heic");

/// `len` bytes of `two-colors.heic` from `at`.
fn part(at: usize, len: usize) -> Vec<u8> {
    TWO_COLORS[at..at + len].to_vec()
}

/// A box of `kind` holding `body`.
fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut b = u32::try_from(body.len() + 8)
        .unwrap()
        .to_be_bytes()
        .to_vec();
    b.extend_from_slice(kind);
    b.extend_from_slice(body);
    b
}

/// A box of `kind` with a version (and no flags) before `body`.
fn full(kind: &[u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
    boxed(kind, &[&[version, 0, 0, 0], body].concat())
}

/// The parts of a HEIC photo, put together by [`Photo::bytes`].
struct Photo {
    /// Each item and its data, kept in the image data in this order.
    items: Vec<(u16, Vec<u8>)>,
    iinf: Vec<u8>,
    pitm: Vec<u8>,
    iref: Vec<u8>,
    /// The boxes in `ipco`, numbered from 1.
    properties: Vec<Vec<u8>>,
    /// Each item and its properties, as `ipma` gives them.
    ipma: Vec<(u16, Vec<u8>)>,
    /// The `iloc` box; when none, it is made from `items`.
    iloc: Option<Vec<u8>>,
}

/// Where the first item's data starts: the image data comes right after `ftyp`.
const DATA_AT: u32 = 0x1c + 8;

impl Photo {
    /// `two-colors.heic`: item 1 the picture, item 2 its Exif.
    fn two_colors() -> Self {
        Photo {
            items: vec![(1, part(0x1e1, 0xc7)), (2, part(0x2a8, 0x38))],
            iinf: part(0x7d, 0x38),
            pitm: part(0xb5, 0x0e),
            iref: part(0x1bf, 0x1a),
            properties: vec![
                hvcc(&vps(), &sps(), &pps()),
                part(0x148, 0x13), // colr
                part(0x15b, 0x14), // ispe: 64 by 64
                part(0x16f, 0x28), // clap: to 32 by 16
                part(0x197, 0x10), // pixi
            ],
            ipma: vec![(1, vec![0x81, 2, 3, 5, 0x84])],
            iloc: None,
        }
    }

    /// Where each item is in [`Photo::bytes`], and how long.
    fn places(&self) -> Vec<(u16, u32, u64)> {
        let mut at = DATA_AT;
        self.items
            .iter()
            .map(|(id, data)| {
                let place = (*id, at, data.len() as u64);
                at += u32::try_from(data.len()).unwrap();
                place
            })
            .collect()
    }

    fn bytes(&self) -> Vec<u8> {
        let data: Vec<u8> = self.items.iter().flat_map(|(_, d)| d.clone()).collect();
        let iloc = self.iloc.clone().unwrap_or_else(|| iloc(4, &self.places()));
        let mut ipma = u32::try_from(self.ipma.len())
            .unwrap()
            .to_be_bytes()
            .to_vec();
        for (id, with) in &self.ipma {
            ipma.extend(id.to_be_bytes());
            ipma.push(u8::try_from(with.len()).unwrap());
            ipma.extend(with);
        }
        // With no properties, the photo has no `ipco` box at all.
        let ipco = if self.properties.is_empty() {
            Vec::new()
        } else {
            boxed(b"ipco", &self.properties.concat())
        };
        let iprp = boxed(b"iprp", &[ipco, full(b"ipma", 0, &ipma)].concat());
        let hdlr = part(0x28, 0x21);
        let meta = full(
            b"meta",
            0,
            &[
                hdlr,
                self.pitm.clone(),
                self.iinf.clone(),
                iloc,
                iprp,
                self.iref.clone(),
            ]
            .concat(),
        );
        [part(0, 0x1c), boxed(b"mdat", &data), meta].concat()
    }
}

/// An `iloc` box giving each item (its id, where its data starts and how long it is) one
/// extent, its length in `length_size` bytes.
fn iloc(length_size: u8, items: &[(u16, u32, u64)]) -> Vec<u8> {
    let mut b = vec![0x40 | length_size, 0x40];
    b.extend(u16::try_from(items.len()).unwrap().to_be_bytes());
    for (id, at, len) in items {
        b.extend(id.to_be_bytes());
        b.extend([0, 0]);
        b.extend(at.to_be_bytes());
        b.extend(1u16.to_be_bytes());
        b.extend([0; 4]);
        b.extend(&len.to_be_bytes()[8 - usize::from(length_size)..]);
    }
    full(b"iloc", 0, &b)
}

fn vps() -> Vec<u8> {
    part(0xf7, 24)
}

fn sps() -> Vec<u8> {
    part(0x114, 41)
}

fn pps() -> Vec<u8> {
    part(0x142, 6)
}

/// An `hvcC` box with the parameter sets `vps`, `sps` and `pps`.
fn hvcc(vps: &[u8], sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let mut b = part(0xdb, 22);
    b.push(3);
    for (kind, nal) in [(32, vps), (33, sps), (34, pps)] {
        b.push(0x40 | kind);
        b.extend(1u16.to_be_bytes());
        b.extend(u16::try_from(nal.len()).unwrap().to_be_bytes());
        b.extend(nal);
    }
    boxed(b"hvcC", &b)
}

/// The bits of a parameter set after its 2-byte header, without its stop bit and the bytes
/// that keep start codes out of it.
fn rbsp_bits(nal: &[u8]) -> Vec<bool> {
    let mut bytes = Vec::new();
    for &b in &nal[2..] {
        if b == 3 && bytes.ends_with(&[0, 0]) {
            continue;
        }
        bytes.push(b);
    }
    let mut bits: Vec<bool> = bytes
        .iter()
        .flat_map(|b| (0..8).rev().map(move |i| b >> i & 1 == 1))
        .collect();
    let stop = bits.iter().rposition(|&b| b).unwrap();
    bits.truncate(stop);
    bits
}

/// A parameter set with the header of `like` and the bits `bits`.
fn nal_of(like: &[u8], bits: &[bool]) -> Vec<u8> {
    let mut bits = bits.to_vec();
    bits.push(true);
    bits.resize(bits.len().div_ceil(8) * 8, false);
    let mut out = like[..2].to_vec();
    for byte in bits.chunks(8) {
        let b = byte.iter().fold(0u8, |n, &bit| n << 1 | u8::from(bit));
        if b <= 3 && out.len() >= 4 && out.ends_with(&[0, 0]) {
            out.push(3);
        }
        out.push(b);
    }
    out
}

/// `n` as an unsigned Exp-Golomb code.
fn ue(n: u64) -> Vec<bool> {
    let v = n + 1;
    let len = 64 - v.leading_zeros() as usize;
    let mut bits = vec![false; len - 1];
    bits.extend((0..len).rev().map(|i| v >> i & 1 == 1));
    bits
}

/// Reads an Exp-Golomb code from `bits` at `at`, moving past it.
fn read_ue(bits: &[bool], at: &mut usize) -> u64 {
    let zeros = bits[*at..].iter().take_while(|&&b| !b).count();
    let end = *at + 2 * zeros + 1;
    let v = bits[*at + zeros..end]
        .iter()
        .fold(0u64, |n, &b| n << 1 | u64::from(b));
    *at = end;
    v - 1
}

/// The SPS saying a picture of `w` by `h`.
fn sps_sized(w: u64, h: u64) -> Vec<u8> {
    let mut bits = rbsp_bits(&sps());
    // After the VPS id, sub-layers and profile: 4 + 3 + 1 + 96 bits.
    let mut at = 104;
    read_ue(&bits, &mut at); // its id
    read_ue(&bits, &mut at); // chroma format: not 3, so no flag follows
    let start = at;
    read_ue(&bits, &mut at);
    read_ue(&bits, &mut at);
    bits.splice(start..at, [ue(w), ue(h)].concat());
    nal_of(&sps(), &bits)
}

#[test]
fn a_photo_rebuilt_from_its_parts_decodes_as_the_photo_does() {
    let rebuilt = Photo::two_colors().bytes();
    assert_ne!(rebuilt, TWO_COLORS);
    let mut a = decoder(TWO_COLORS);
    let mut b = decoder(&rebuilt);

    assert_eq!(a.decode().unwrap(), b.decode().unwrap());
    assert_eq!(a.exif_data(), b.exif_data());
    assert!(b.exif_data().is_some());
    // Its parameter sets read back and made again are the same.
    for nal in [vps(), sps(), pps()] {
        assert_eq!(nal_of(&nal, &rbsp_bits(&nal)), nal);
    }
    assert_eq!(sps_sized(64, 64), sps());
}

#[test]
fn an_exif_claiming_a_terabyte_is_left_out() {
    let mut photo = Photo::two_colors();
    let mut places = photo.places();
    places[1].2 = 1 << 40;
    photo.iloc = Some(iloc(8, &places));
    let bytes = photo.bytes();
    let mut d = decoder(&bytes);

    assert!(d.decode().is_ok());
    assert_eq!(d.exif_data(), None);
}

/// `ftyp` and then an `mdat` box that says it holds `claimed` bytes, given as a 64-bit size,
/// with 8 bytes in it.
fn image_data_claiming(claimed: u64) -> Vec<u8> {
    let mut b = part(0, 0x1c);
    b.extend(1u32.to_be_bytes());
    b.extend(b"mdat");
    b.extend(claimed.to_be_bytes());
    b.extend([0; 8]);
    b
}

#[test]
fn image_data_claiming_more_than_the_file_is_refused_before_it_is_read() {
    for claimed in [100 << 20, u64::MAX] {
        let bytes = image_data_claiming(claimed);
        let e = decoder(&bytes).decode_headers().unwrap_err();

        assert!(format!("{e:?}").contains("longer than the file"), "{e:?}");
    }
}

/// An `infe` box: item `id` of `kind`.
fn infe(id: u16, kind: &[u8; 4]) -> Vec<u8> {
    full(
        b"infe",
        2,
        &[&id.to_be_bytes()[..], &[0, 0], kind, b"\0"].concat(),
    )
}

/// [`Photo::two_colors`] with an alpha image, item 3, that is `w` by `h` before it is cropped
/// to the colour image's 32 by 16.
fn with_alpha(w: u32, h: u32) -> Photo {
    let mut photo = Photo::two_colors();
    let picture = photo.items[0].1.clone();
    photo.items.push((3, picture));
    photo.iinf = full(
        b"iinf",
        0,
        &[
            &3u16.to_be_bytes()[..],
            &infe(1, b"hvc1"),
            &infe(2, b"Exif"),
            &infe(3, b"hvc1"),
        ]
        .concat(),
    );
    let one =
        |from: u16, to: u16| [from.to_be_bytes(), 1u16.to_be_bytes(), to.to_be_bytes()].concat();
    photo.iref = full(
        b"iref",
        0,
        &[boxed(b"cdsc", &one(2, 1)), boxed(b"auxl", &one(3, 1))].concat(),
    );
    let clap: Vec<u8> = [32u32, 1, 16, 1, 0, 1, 0, 1]
        .iter()
        .flat_map(|n| n.to_be_bytes())
        .collect();
    photo.properties.extend([
        full(b"ispe", 0, &[w.to_be_bytes(), h.to_be_bytes()].concat()),
        boxed(b"clap", &clap),
        full(b"auxC", 0, b"urn:mpeg:hevc:2015:auxid:1\0"),
    ]);
    photo.ipma.push((3, vec![0x81, 6, 0x87, 8]));
    photo
}

#[test]
fn an_alpha_image_too_large_before_cropping_is_left_out() {
    let fits = with_alpha(64, 64).bytes();
    let mut d = decoder(&fits);
    d.decode_headers().unwrap();
    assert_eq!(d.colorspace().map(|c| c.num_components()), Some(4));

    let bytes = with_alpha(1_000_000, 1_000_000).bytes();
    let mut d = decoder(&bytes);

    assert!(d.decode().is_ok());
    assert_eq!(d.colorspace().map(|c| c.num_components()), Some(3));
}

/// The PPS with tiles: `cols` by `rows`, of the given widths and heights in CTBs (all but the
/// last of each), or spread evenly when none are given.
fn pps_tiled(cols: u64, rows: u64, widths: &[u64], heights: &[u64]) -> Vec<u8> {
    let mut bits = rbsp_bits(&pps());
    // Tiles on; after it, the wavefront flag at 23.
    bits[22] = true;
    let even = widths.is_empty() && heights.is_empty();
    let mut tiles = [ue(cols - 1), ue(rows - 1), vec![even]].concat();
    for n in widths.iter().chain(heights) {
        tiles.extend(ue(n - 1));
    }
    tiles.push(true);
    bits.splice(24..24, tiles);
    nal_of(&pps(), &bits)
}

/// [`Photo::two_colors`] with the PPS `pps`.
fn with_pps(pps: &[u8]) -> Vec<u8> {
    let mut photo = Photo::two_colors();
    photo.properties[0] = hvcc(&vps(), &sps(), pps);
    photo.bytes()
}

/// Decodes the photo with `pps` and checks it fails on its tiles.
fn refused_for_its_tiles(pps: &[u8]) {
    let bytes = with_pps(pps);
    let e = decoder(&bytes).decode().unwrap_err();

    assert!(format!("{e:?}").contains("tile"), "{e:?}");
}

#[test]
fn tiles_wider_or_taller_than_the_picture_are_refused() {
    refused_for_its_tiles(&pps_tiled(2, 1, &[1000], &[]));
    refused_for_its_tiles(&pps_tiled(1, 2, &[], &[1000]));
}

#[test]
fn more_tiles_than_the_picture_has_room_for_are_refused() {
    refused_for_its_tiles(&pps_tiled((1 << 32) - 1, 1, &[], &[]));
    refused_for_its_tiles(&pps_tiled(1, (1 << 32) - 1, &[], &[]));
}

#[test]
fn more_item_pieces_than_the_location_box_can_hold_are_refused() {
    // Pieces with no offset or length take no bytes, so a short box could list
    // 65,535 of them for each of thousands of items.
    let mut item = vec![0, 0x40, 0, 1];
    item.extend([0, 1, 0, 0]);
    item.extend(DATA_AT.to_be_bytes());
    item.extend(u16::MAX.to_be_bytes());
    let mut photo = Photo::two_colors();
    photo.iloc = Some(full(b"iloc", 0, &item));
    let bytes = photo.bytes();

    let e = decoder(&bytes).decode_headers().unwrap_err();

    assert!(format!("{e:?}").contains("extents"), "{e:?}");
}

#[test]
fn a_picture_larger_inside_its_hevc_data_than_the_photo_says_is_refused() {
    let mut photo = Photo::two_colors();
    photo.properties[0] = hvcc(&vps(), &sps_sized(4096, 4096), &pps());
    let bytes = photo.bytes();

    let e = decoder(&bytes).decode().unwrap_err();

    assert!(format!("{e:?}").contains("larger than the image"), "{e:?}");
}

/// Decodes `bytes` with the decoder the app uses, failing the test on a panic.
fn decoded(bytes: &[u8]) -> Result<Vec<u8>, String> {
    decoder(bytes).decode().map_err(|e| format!("{e:?}"))
}

#[test]
fn a_grid_photo_with_no_properties_box_is_an_error() {
    // A grid takes its size from its own data, so it gets as far as the colour profile.
    let mut photo = Photo::two_colors();
    photo.items.push((4, vec![0, 0, 0, 0, 0, 32, 0, 16]));
    photo.iinf = full(
        b"iinf",
        0,
        &[
            &3u16.to_be_bytes()[..],
            &infe(1, b"hvc1"),
            &infe(2, b"Exif"),
            &infe(4, b"grid"),
        ]
        .concat(),
    );
    photo.pitm = full(b"pitm", 0, &4u16.to_be_bytes());
    let one =
        |from: u16, to: u16| [from.to_be_bytes(), 1u16.to_be_bytes(), to.to_be_bytes()].concat();
    photo.iref = full(
        b"iref",
        0,
        &[boxed(b"cdsc", &one(2, 1)), boxed(b"dimg", &one(4, 1))].concat(),
    );
    photo.properties.clear();
    photo.ipma.clear();

    assert!(decoded(&photo.bytes()).is_err());
}

#[test]
fn picture_data_with_no_sequence_parameters_is_an_error() {
    // Every parameter set slot holds a VPS, so no SPS is ever read.
    let mut photo = Photo::two_colors();
    photo.properties[0] = hvcc(&vps(), &vps(), &vps());

    assert!(decoded(&photo.bytes()).is_err());
}

#[test]
fn a_picture_parameter_set_numbered_above_15_is_kept() {
    // Ids run to 63; the slice still asks for PPS 0, which is not there.
    let mut bits = rbsp_bits(&pps());
    let mut at = 0;
    read_ue(&bits, &mut at);
    bits.splice(0..at, ue(20));
    let mut photo = Photo::two_colors();
    photo.properties[0] = hvcc(&vps(), &sps(), &nal_of(&pps(), &bits));

    assert!(decoded(&photo.bytes()).is_err());
}

#[test]
fn a_properties_box_holding_more_than_20000_properties_is_refused() {
    // The limit every other list of entries has; each empty box is only 8 bytes.
    let mut photo = Photo::two_colors();
    photo
        .properties
        .extend(std::iter::repeat_n(boxed(b"zzzz", &[]), 19_996));

    let e = decoded(&photo.bytes()).unwrap_err();

    assert!(e.contains("properties"), "{e}");
}

/// [`Photo::two_colors`] with an uncompressed (`unci`) picture of 1,024 by 1,024 one-pixel tiles
/// instead, each compressed on its own: `padding` padding components, then its grey one, each
/// tile's rows and the tile itself padded to `align` bytes.
fn unci_padded(padding: u32, align: u32) -> Photo {
    let mut photo = Photo::two_colors();
    photo.items[0].1 = vec![0];
    photo.iinf = full(
        b"iinf",
        0,
        &[
            &2u16.to_be_bytes()[..],
            &infe(1, b"unci"),
            &infe(2, b"Exif"),
        ]
        .concat(),
    );
    // Component types: grey, then padding.
    let cmpd = [
        &2u32.to_be_bytes()[..],
        &0u16.to_be_bytes(),
        &12u16.to_be_bytes(),
    ]
    .concat();
    let mut uncc = [&[0u8; 8][..], &(padding + 1).to_be_bytes()].concat();
    for _ in 0..padding {
        uncc.extend([0, 1, 0, 0, 0]);
    }
    uncc.extend([0, 0, 7, 0, 0]);
    // No subsampling, each component of all tiles in turn, no blocks or flags, no pixel size.
    uncc.extend([0, 4, 0, 0]);
    for n in [0, align, align, 1023, 1023] {
        uncc.extend(u32::to_be_bytes(n));
    }
    photo.properties = vec![
        full(
            b"ispe",
            0,
            &[1024u32.to_be_bytes(), 1024u32.to_be_bytes()].concat(),
        ),
        boxed(b"cmpd", &cmpd),
        boxed(b"uncC", &uncc),
        // zlib, one unit per tile
        full(b"cmpC", 0, b"zlib\x02"),
        // One unit, its offset implied and its size in one byte.
        full(
            b"icef",
            0,
            &[&[0u8][..], &1u32.to_be_bytes(), &[1]].concat(),
        ),
    ];
    photo.ipma = vec![(1, vec![1, 2, 3, 4, 5])];
    photo
}

#[test]
fn uncompressed_padding_too_large_to_add_up_is_an_error() {
    // 5,000 padding components each take 2^32 - 1 bytes in each of 2^20 tiles.
    let photo = unci_padded(5000, u32::MAX);

    let e = decoded(&photo.bytes()).unwrap_err();

    assert!(e.contains("padding is too large"), "{e}");
}

#[test]
fn a_picture_not_a_whole_number_of_coding_blocks_is_an_error() {
    // One pixel wide, its colour planes, half as wide, would have no pixels at all.
    let mut photo = Photo::two_colors();
    photo.properties[0] = hvcc(&vps(), &sps_sized(1, 64), &pps());

    let e = decoded(&photo.bytes()).unwrap_err();

    assert!(e.contains("coding blocks"), "{e}");
}
