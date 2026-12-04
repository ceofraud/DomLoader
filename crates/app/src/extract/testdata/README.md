RAR archives for the extraction tests, which can't be made without RAR
itself: from libarchive's test suite
(<https://github.com/libarchive/libarchive/tree/master/libarchive/test>,
BSD-2-Clause), decoded from their `.uu` files.

- `single.rar`: `test_read_format_rar5_compressed.rar`, one file, `test.bin`.
- `multi.part1.rar` … `multi.part3.rar`:
  `test_rar_multivolume_single_file.part1.rar` …, one file split over
  three parts.
