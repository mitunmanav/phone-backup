# Vendored crates

Copies of published crates with a fix the published version does not have yet. Cargo uses each
one in place of the crates.io release through `[patch.crates-io]` in `Cargo.toml` (and in
`fuzz/Cargo.toml`, which is its own workspace). The crate's own licence files stay with it.

Go back to the published crate once a release has the fix: delete its folder here and its
`[patch.crates-io]` lines, then run `cargo update -p <crate>` and the tests.

## zune-heic 0.5.1

From crates.io, zune-image commit 1ce132fb337b66df1936fab9f5bb60f09ad99007
(`crates/zune-heic`), licensed MIT OR Apache-2.0 OR Zlib. Left out: `Cargo.lock` and the
registry's marker files.

Changed: `src/hevc_decoder/quadtree/wpp.rs`. A HEIC photo is decoded a row at a time on several
threads, and a row waits for the row above it. When the decoder panicked on one row of a damaged
photo, the rows below it waited for that row forever, so converting the photo never ended and
kept the processor busy. A row that panics now stops the other rows and lets the row below go
on, and the panic reaches the app, which counts the photo as one it could not read.
`tests/it/tools.rs` (`a_photo_damaged_partway_down_…`) checks it.

Changed: `src/decoder.rs`, the Exif. Its length came from the file and was given to the memory
whole, so a damaged photo claiming a terabyte of Exif closed the app. An Exif longer than the
rest of the file, or than 16 MiB, is now left out, and its place is added without overflowing.
`src/tools/heic/damaged.rs` (`an_exif_claiming_a_terabyte_is_left_out`) checks it.

Changed: `src/decoder.rs`, the image data (`mdat`). Its size came from the file and was given to
the memory before it was read, so a tiny damaged file could ask for the whole limit, and a 64-bit
size could overflow the limit's check. Image data longer than the rest of the file is now refused
before any memory is given to it, data "to the end of the file" is checked before it is read, and
the check cannot overflow. `src/tools/heic/damaged.rs`
(`image_data_claiming_more_than_the_file_is_refused_before_it_is_read`) checks it.

Changed: `src/decoder.rs`, the alpha image. Only its size after cropping was checked, but its
size before cropping is what is given memory, so a damaged photo with a huge alpha image closed
the app. An alpha image over the colour image's size limits is now left out, as one that cannot
be read already was. `src/tools/heic/damaged.rs`
(`an_alpha_image_too_large_before_cropping_is_left_out`) checks it.

Changed: `src/hevc_decoder/nal_unit_parsers/pps.rs`, the tiles. Their count came from the file
unchecked, so a damaged photo could ask for gigabytes for billions of tiles, and tile sizes
reaching past the picture made the decoder panic. More tiles than the picture has CTBs, or tile
sizes that leave no room for the last tile, are now an error. `src/tools/heic/damaged.rs`
(`more_tiles_than_the_picture_has_room_for_are_refused`,
`tiles_wider_or_taller_than_the_picture_are_refused`) checks it.

Changed: `src/headers.rs`, item locations (`iloc`). An item's extent count was not checked
against the bytes left in the box, and extents whose fields take no bytes let a short box list
65,535 for each of thousands of items, asking for tens of gigabytes. An item listing more
extents than its box can hold is now an error. `src/tools/heic/damaged.rs`
(`more_item_pieces_than_the_location_box_can_hold_are_refused`) checks it.

Changed: `src/hevc_decoder.rs` and `src/decoder.rs`, the picture size in the HEVC data. Only the
photo's own size was checked; the size in each picture's parameter set (SPS) was given memory
unchecked, up to 65,536 by 65,536 for each tile. A picture larger than the whole image, plus 64
pixels of padding, is now an error. `src/tools/heic/damaged.rs`
(`a_picture_larger_inside_its_hevc_data_than_the_photo_says_is_refused`) checks it.

Changed: `src/decoder.rs`, the colour profile. Reading it assumed the photo has a properties box
(`ipco`) and panicked when a grid photo had none. It is now read only when there is one.
`src/tools/heic/damaged.rs` (`a_grid_photo_with_no_properties_box_is_an_error`) checks it.

Changed: `src/hevc_decoder.rs`, picture data before any SPS. It panicked (`expect`); it is now
an error. `src/tools/heic/damaged.rs` (`picture_data_with_no_sequence_parameters_is_an_error`)
checks it.

Changed: `src/hevc_decoder.rs`, the picture parameter sets (PPS). Their ids run from 0 to 63,
but only 16 were kept, so a PPS numbered 16 or more panicked. All 64 are now kept.
`src/tools/heic/damaged.rs` (`a_picture_parameter_set_numbered_above_15_is_kept`) checks it.

Changed: `src/headers.rs`, the properties box (`ipco`). Every other list of entries is held to
20,000, but properties had no limit, so each 8-byte empty box in a damaged photo was kept, and a
100 MiB file could ask for about a gigabyte. More than 20,000 properties is now an error.
`src/tools/heic/damaged.rs` (`a_properties_box_holding_more_than_20000_properties_is_refused`)
checks it.

Changed: `src/unci.rs`, padding in uncompressed (`unci`) pictures. The sizes worked out from
row, tile and pixel padding were added and multiplied unchecked, so padding near 4 GiB on many
components or tiles overflowed and panicked. Working out a size that overflows is now an error,
as no data could hold it. `src/tools/heic/damaged.rs`
(`uncompressed_padding_too_large_to_add_up_is_an_error`) checks it.

Changed: `src/hevc_decoder/nal_unit_parsers/sps.rs`, the picture size in each SPS. It was not
checked to be a whole number of minimum coding blocks, as the standard requires (7.4.3.2.1), so
a picture one pixel wide had colour planes with no pixels, and turning a row to RGB in
`src/colour.rs` took the last of an empty row and panicked (as did other steps). A size of 0 or
not a whole number of coding blocks is now an error. `src/tools/heic/damaged.rs`
(`a_picture_not_a_whole_number_of_coding_blocks_is_an_error`) checks it.
