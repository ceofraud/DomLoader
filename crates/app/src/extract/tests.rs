use super::*;

fn parse(name: &str) -> (String, String, Option<Parts>, bool) {
    let a = Archive::parse(name).unwrap_or_else(|| panic!("{name} is an archive"));
    (a.first, a.base, a.parts, a.tarball)
}

#[test]
fn archives_are_told_by_their_names() {
    assert_eq!(
        parse("Show.zip"),
        ("Show.zip".into(), "Show".into(), None, false)
    );
    assert_eq!(
        parse("a.b.7Z"),
        ("a.b.7Z".into(), "a.b".into(), None, false)
    );
    assert_eq!(parse("x.tar"), ("x.tar".into(), "x".into(), None, false));
    // a tar inside a compressed file: unpacked through both
    assert_eq!(
        parse("x.tar.gz"),
        ("x.tar.gz".into(), "x".into(), None, true)
    );
    assert_eq!(parse("x.TGZ"), ("x.TGZ".into(), "x".into(), None, true));
    assert_eq!(
        parse("x.tar.zst"),
        ("x.tar.zst".into(), "x".into(), None, true)
    );
    // a single compressed file is no tarball
    assert_eq!(
        parse("disc.iso.xz"),
        ("disc.iso.xz".into(), "disc.iso".into(), None, false)
    );
    for name in [
        "movie.mkv",
        "disc.iso",
        "book.cbz",
        "app.apk",
        "x.part",
        "noext",
        ".zip",
        "a.000",
        // raw video, not parts of a split file
        "clip.264",
        "Show.2024.265",
    ] {
        assert_eq!(Archive::parse(name), None, "{name}");
    }
}

#[test]
fn split_archives_name_their_first_part() {
    let rar = |prefix: &str| {
        Some(Parts::Rar {
            prefix: prefix.into(),
        })
    };
    assert_eq!(
        parse("Show.S01.part2.rar"),
        (
            "Show.S01.part1.rar".into(),
            "Show.S01".into(),
            rar("Show.S01.part"),
            false
        )
    );
    assert_eq!(parse("a.part07.RAR").0, "a.part01.RAR");
    assert_eq!(parse("a.part001.rar").0, "a.part001.rar");
    let old = || Some(Parts::OldRar { stem: "a".into() });
    assert_eq!(parse("a.rar"), ("a.rar".into(), "a".into(), old(), false));
    assert_eq!(parse("a.r00"), ("a.rar".into(), "a".into(), old(), false));
    assert_eq!(parse("a.r17"), ("a.rar".into(), "a".into(), old(), false));
    let numbered = |stem: &str| Some(Parts::Numbered { stem: stem.into() });
    assert_eq!(
        parse("a.7z.003"),
        ("a.7z.001".into(), "a".into(), numbered("a.7z"), false)
    );
    assert_eq!(
        parse("film.mkv.002"),
        (
            "film.mkv.001".into(),
            "film.mkv".into(),
            numbered("film.mkv"),
            false
        )
    );

    let set = Archive::parse("x.part1.rar").unwrap();
    assert!(set.has_part("x.part1.rar"));
    assert!(set.has_part("X.PART3.RAR"));
    assert!(!set.has_part("y.part1.rar"));
    assert!(!set.has_part("x.rar"));
    let set = Archive::parse("x.7z.001").unwrap();
    assert!(set.has_part("x.7z.012"));
    assert!(!set.has_part("x.7z"));
    // later parts with no extension before their number, which aren't
    // archives by their names alone, may be the first one's parts: which
    // the parts beside them tell
    let set = Archive::parse("Show.2024.001").unwrap();
    assert_eq!(Archive::parse("Show.2024.002"), None);
    assert!(!set.has_part("Show.2024.002"));
    assert_eq!(set.numbered_part("Show.2024.002"), Some(2));
    assert_eq!(set.numbered_part("show.2024.015"), Some(15));
    assert_eq!(set.numbered_part("Show.2024.000"), None);
    assert_eq!(set.numbered_part("Other.002"), None);
    let set = Archive::parse("name (1).001").unwrap();
    assert_eq!(set.numbered_part("name (1).002"), Some(2));
    assert_eq!(set.numbered_part("name.002"), None);
}

#[test]
fn progress_and_lines_are_read_apart() {
    let mut out = Output::default();
    // what 7-Zip writes: progress redrawn in place with backspaces, lines
    // between, and split anywhere across reads
    assert_eq!(
        out.feed(b"  0M Scan\x08\x08\x08\x08\x08\x08\x08\x08\x08         "),
        None
    );
    assert_eq!(out.feed(b"\x08\x08\x08\x08  4"), None);
    assert_eq!(out.feed(b"2% 3 - a.txt\x08\x08\x08"), Some(42));
    assert_eq!(
        out.feed(b"ERROR: CRC Failed : a.txt\n100% - a.txt\x08\x08"),
        Some(100)
    );
    assert_eq!(
        out.feed(b"\r\nERRORS:\nMissing volume : x.part3.rar\n\n"),
        None
    );
    assert_eq!(
        out.lines,
        [
            "ERROR: CRC Failed : a.txt",
            "ERRORS:",
            "Missing volume : x.part3.rar"
        ]
    );
    // Windows: lines end in \r\n
    let mut out = Output::default();
    out.feed(b"ERROR: CRC Failed : a.txt\r\nERRORS:\r\nMissing volume : x.part3.rar\r\n");
    assert_eq!(
        out.lines,
        [
            "ERROR: CRC Failed : a.txt",
            "ERRORS:",
            "Missing volume : x.part3.rar"
        ]
    );
    assert_eq!(parse_percent(" 7% 1 Open"), Some(7));
    assert_eq!(parse_percent("200%"), None);
    assert_eq!(parse_percent("50 % off"), None);
}

#[test]
fn failures_are_put_in_a_few_words() {
    let lines = |ls: &[&str]| ls.iter().map(ToString::to_string).collect::<Vec<_>>();
    let missing = lines(&["ERRORS:", "Missing volume : x.part3.rar"]);
    assert_eq!(diagnose(&missing, true), Failure::MissingParts);
    assert_eq!(
        diagnose(&missing, false),
        Failure::Failed("the archive is incomplete".into())
    );
    assert_eq!(
        diagnose(&lines(&["ERROR: Wrong password : a.txt"]), false),
        Failure::Failed("it is password-protected".into())
    );
    assert_eq!(
        diagnose(
            &lines(&[
                "ERROR: x.zip",
                "Open ERROR: Cannot open the file as [zip] archive"
            ]),
            false
        ),
        Failure::Failed("7-Zip can't open it as an archive".into())
    );
    assert_eq!(
        diagnose(&lines(&["ERROR: Something odd", "ERRORS:"]), false),
        Failure::Failed("Something odd".into())
    );
    assert_eq!(diagnose(&[], false), Failure::Failed("7-Zip failed".into()));
    // "encrypted" in a file's name says nothing of a password
    assert_eq!(
        diagnose(&lines(&["ERROR: CRC Failed : encrypted_notes.txt"]), false),
        Failure::Failed("the archive is damaged".into())
    );
    assert_eq!(
        diagnose(
            &lines(&[
                "ERROR: x.7z",
                "Cannot open encrypted archive. Wrong password?"
            ]),
            false
        ),
        Failure::Failed("it is password-protected".into())
    );
}

#[test]
fn merging_loses_no_file() {
    let dir = temp_dir("merge");
    let (from, to) = (dir.join("from"), dir.join("to"));
    std::fs::create_dir_all(from.join("sub")).unwrap();
    std::fs::create_dir_all(to.join("sub")).unwrap();
    std::fs::write(from.join("same.diz"), b"diz").unwrap();
    std::fs::write(to.join("same.diz"), b"diz").unwrap();
    std::fs::write(from.join("movie.avi"), b"cd2").unwrap();
    std::fs::write(to.join("movie.avi"), b"cd1").unwrap();
    std::fs::write(from.join("sub/new.txt"), b"new").unwrap();
    merge(&from, &to).unwrap();
    let read = |name: &str| std::fs::read(to.join(name)).unwrap();
    // the same file once; a different one beside it, not over it
    assert_eq!(read("same.diz"), b"diz");
    assert!(!to.join("same (1).diz").exists());
    assert_eq!(read("movie.avi"), b"cd1");
    assert_eq!(read("movie (1).avi"), b"cd2");
    assert_eq!(read("sub/new.txt"), b"new");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn numbered_copies_of_split_archives_keep_together() {
    let a = Archive::parse("x.part2 (1).rar").unwrap();
    assert_eq!(a.first, "x.part1 (1).rar");
    assert_eq!(a.base, "x (1)");
    assert_eq!(a.copy.as_deref(), Some(" (1)"));
    assert!(a.has_part("x.part3 (1).rar"));
    // not the first copy's parts, nor another copy's
    assert!(!a.has_part("x.part3.rar"));
    assert!(!a.has_part("x.part3 (2).rar"));
    let a = Archive::parse("Set.7z (2).003").unwrap();
    assert_eq!(
        (a.first.as_str(), a.base.as_str()),
        ("Set.7z (2).001", "Set (2)")
    );
    let a = Archive::parse("old (1).r07").unwrap();
    assert_eq!(a.first, "old (1).rar");
    assert!(a.has_part("old (1).rar"));
    // a single archive's number is just part of its name
    let a = Archive::parse("Movie (2005).zip").unwrap();
    assert_eq!((a.base.as_str(), a.copy), ("Movie (2005)", None));
}

/// An empty folder of its own for test `name`.
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("domloader-x-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_numbered_split_is_its_run_of_parts_only() {
    let dir = temp_dir("numbered-run");
    for name in [
        "Show.2024.001",
        "Show.2024.002",
        "Show.2024.003",
        "Show.2024.264",
    ] {
        std::fs::write(dir.join(name), b"x").unwrap();
    }
    let set = Archive::parse("Show.2024.001").unwrap();
    let names: Vec<String> = set
        .files_in(&dir)
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    // raw video of the same name beside it isn't a part, nor deleted with them
    assert_eq!(names, ["Show.2024.001", "Show.2024.002", "Show.2024.003"]);
    assert!(set.has_part_in(&dir, "Show.2024.003"));
    assert!(!set.has_part_in(&dir, "Show.2024.264"));
    assert_eq!(set.numbered_run(&dir, []), 3);
    // parts still coming count: up to them, not past a gap
    assert_eq!(
        set.numbered_run(&dir, ["Show.2024.004", "Show.2024.006"]),
        4
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn free_names_are_numbered() {
    let dir = temp_dir("names");
    assert_eq!(free_name(&dir, "a", true), dir.join("a"));
    std::fs::create_dir(dir.join("a")).unwrap();
    assert_eq!(free_name(&dir, "a", true), dir.join("a (1)"));
    std::fs::write(dir.join("f.iso"), b"").unwrap();
    std::fs::write(dir.join("f (1).iso"), b"").unwrap();
    assert_eq!(free_name(&dir, "f.iso", false), dir.join("f (2).iso"));
    // not an extension: numbered at the end
    std::fs::write(dir.join("Show S01 - complete edition"), b"").unwrap();
    assert_eq!(
        free_name(&dir, "Show S01 - complete edition", false),
        dir.join("Show S01 - complete edition (1)")
    );
    // a folder's dots aren't an extension either
    std::fs::create_dir(dir.join("Show.S01")).unwrap();
    assert_eq!(free_name(&dir, "Show.S01", true), dir.join("Show.S01 (1)"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The rest needs the 7-Zip built in: every platform DomLoader ships for.
#[cfg(sevenzip)]
mod with_7zip {
    use super::*;

    /// 7-Zip, written into a folder of the test's own.
    fn seven_zip(dir: &Path) -> PathBuf {
        sevenzip::install_in(&dir.join("bin")).expect("7-Zip installs")
    }

    /// Pack `files` (relative to `src`) into `archive` with 7-Zip's `args`.
    fn pack(exe: &Path, src: &Path, archive: &Path, args: &[&str], files: &[&str]) {
        let status = sevenzip::command(exe)
            .arg("a")
            .args(["-bso0", "-bsp0", "-bse0"])
            .args(args)
            .arg(archive)
            .args(files)
            .current_dir(src)
            .status()
            .unwrap();
        assert!(
            status.success(),
            "7-Zip couldn't make {}",
            archive.display()
        );
    }

    /// Some files to pack: `one.txt`, and `big.bin` of `size` bytes that
    /// don't compress.
    fn sources(dir: &Path, size: usize) -> PathBuf {
        let src = dir.join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("one.txt"), b"one").unwrap();
        std::fs::write(src.join("sub/two.txt"), b"two").unwrap();
        let mut x: u32 = 1;
        let noise: Vec<u8> = (0..size)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        std::fs::write(src.join("big.bin"), noise).unwrap();
        src
    }

    fn job(path: &Path, delete: bool) -> Job {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let archive = Archive::parse(&name).unwrap();
        Job {
            id: 1,
            path: path.parent().unwrap().join(&archive.first),
            archive,
            delete,
            nested: false,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Run `job`; where it went, and the progress it reported.
    fn run_job(exe: &Path, job: &Job) -> (Result<PathBuf, Failure>, Vec<f32>) {
        let seen = Mutex::new(Vec::new());
        let result = extract(exe, job, &|f| seen.lock().unwrap().push(f), &|_| {});
        (result, seen.into_inner().unwrap())
    }

    /// The names in `dir`, sorted, hidden ones included.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_zip_of_several_files_unpacks_into_a_folder_of_its_name() {
        let dir = temp_dir("zip");
        let exe = seven_zip(&dir);
        let src = sources(&dir, 1000);
        let downloads = dir.join("dl");
        std::fs::create_dir(&downloads).unwrap();
        let zip = downloads.join("Stuff.zip");
        pack(&exe, &src, &zip, &["-tzip"], &["one.txt", "sub", "big.bin"]);

        let (dest, progress) = run_job(&exe, &job(&zip, false));
        assert_eq!(dest, Ok(downloads.join("Stuff")));
        assert_eq!(progress.last(), Some(&1.0));
        assert_eq!(
            std::fs::read(downloads.join("Stuff/sub/two.txt")).unwrap(),
            b"two"
        );
        assert_eq!(
            names(&downloads.join("Stuff")),
            ["big.bin", "one.txt", "sub"]
        );
        // nothing left behind; the archive kept
        assert_eq!(names(&downloads), ["Stuff", "Stuff.zip"]);

        // again: beside the first, not over it
        let (dest, _) = run_job(&exe, &job(&zip, true));
        assert_eq!(dest, Ok(downloads.join("Stuff (1)")));
        // and asked to, the archive is gone
        assert_eq!(names(&downloads), ["Stuff", "Stuff (1)"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lone_file_or_folder_comes_out_as_itself() {
        let dir = temp_dir("lone");
        let exe = seven_zip(&dir);
        let src = sources(&dir, 10);
        let downloads = dir.join("dl");
        std::fs::create_dir(&downloads).unwrap();
        let one = downloads.join("one.7z");
        pack(&exe, &src, &one, &["-t7z"], &["one.txt"]);
        assert_eq!(
            run_job(&exe, &job(&one, false)).0,
            Ok(downloads.join("one.txt"))
        );
        let folder = downloads.join("folder.7z");
        pack(&exe, &src, &folder, &["-t7z"], &["sub"]);
        assert_eq!(
            run_job(&exe, &job(&folder, false)).0,
            Ok(downloads.join("sub"))
        );
        assert_eq!(
            std::fs::read(downloads.join("sub/two.txt")).unwrap(),
            b"two"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tarball_unpacks_through_both_layers() {
        let dir = temp_dir("tgz");
        let exe = seven_zip(&dir);
        let src = sources(&dir, 300_000);
        let tar = src.join("x.tar");
        pack(&exe, &src, &tar, &["-ttar"], &["one.txt", "sub", "big.bin"]);
        let downloads = dir.join("dl");
        std::fs::create_dir(&downloads).unwrap();
        for (name, kind) in [
            ("Pack.tar.gz", "-tgzip"),
            ("Pack.tbz2", "-tbzip2"),
            ("Pack.tar.xz", "-txz"),
        ] {
            let archive = downloads.join(name);
            pack(&exe, &src, &archive, &[kind], &["x.tar"]);
            let (dest, progress) = run_job(&exe, &job(&archive, true));
            let dest = dest.unwrap_or_else(|e| panic!("{name}: {e:?}"));
            assert_eq!(names(&dest), ["big.bin", "one.txt", "sub"], "{name}");
            assert_eq!(std::fs::read(dest.join("one.txt")).unwrap(), b"one");
            assert_eq!(progress.last(), Some(&1.0));
            std::fs::remove_dir_all(&dest).unwrap();
        }
        // no .tar left between, the archives deleted as asked
        assert_eq!(names(&downloads), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_split_archive_waits_for_all_its_parts() {
        let dir = temp_dir("split");
        let exe = seven_zip(&dir);
        let src = sources(&dir, 350_000);
        let downloads = dir.join("dl");
        std::fs::create_dir(&downloads).unwrap();
        pack(
            &exe,
            &src,
            &downloads.join("Set.7z"),
            &["-t7z", "-mx0", "-v100k"],
            &["big.bin", "one.txt"],
        );
        let parts = names(&downloads);
        assert_eq!(
            parts,
            ["Set.7z.001", "Set.7z.002", "Set.7z.003", "Set.7z.004"]
        );
        let job = job(&downloads.join("Set.7z.002"), true);
        assert_eq!(job.path, downloads.join("Set.7z.001"));
        assert_eq!(job.archive.files_in(&downloads).len(), 4);

        // the last part not there yet
        let last = downloads.join("Set.7z.004");
        std::fs::rename(&last, dir.join("later")).unwrap();
        assert_eq!(run_job(&exe, &job).0, Err(Failure::MissingParts));
        assert_eq!(names(&downloads), &parts[..3], "nothing left behind");

        std::fs::rename(dir.join("later"), &last).unwrap();
        assert_eq!(run_job(&exe, &job).0, Ok(downloads.join("Set")));
        assert_eq!(names(&downloads.join("Set")), ["big.bin", "one.txt"]);
        // every part deleted, as asked
        assert_eq!(names(&downloads), ["Set"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archives_inside_an_archive_unpack_too_when_asked() {
        let dir = temp_dir("nested");
        let exe = seven_zip(&dir);
        let src = sources(&dir, 250_000);
        // a 7z split in three, each part in a zip of its own with the same
        // file_id.diz, the zips in a tar with an .nfo, and a zip that is
        // no zip at all
        let release = dir.join("release");
        std::fs::create_dir(&release).unwrap();
        pack(
            &exe,
            &src,
            &release.join("Set.7z"),
            &["-t7z", "-mx0", "-v100k"],
            &["big.bin", "one.txt"],
        );
        std::fs::write(release.join("file_id.diz"), b"diz").unwrap();
        for n in 1..=3 {
            let part = format!("Set.7z.00{n}");
            let disk = release.join(format!("disk{n}.zip"));
            pack(
                &exe,
                &release,
                &disk,
                &["-tzip"],
                &[part.as_str(), "file_id.diz"],
            );
            std::fs::remove_file(release.join(&part)).unwrap();
        }
        std::fs::remove_file(release.join("file_id.diz")).unwrap();
        std::fs::write(release.join("info.nfo"), b"nfo").unwrap();
        std::fs::write(release.join("broken.zip"), b"not a zip").unwrap();
        let downloads = dir.join("dl");
        std::fs::create_dir(&downloads).unwrap();
        let tar = downloads.join("Release.tar");
        let files = [
            "disk1.zip",
            "disk2.zip",
            "disk3.zip",
            "info.nfo",
            "broken.zip",
        ];
        pack(&exe, &release, &tar, &["-ttar"], &files);

        let mut nested = job(&tar, true);
        nested.nested = true;
        let out = downloads.join("Release");
        assert_eq!(run_job(&exe, &nested).0, Ok(out.clone()));
        // the zips and the 7z parts gone, the broken zip kept
        assert_eq!(
            names(&out),
            [
                "big.bin",
                "broken.zip",
                "file_id.diz",
                "info.nfo",
                "one.txt"
            ]
        );
        assert_eq!(
            std::fs::metadata(out.join("big.bin")).unwrap().len(),
            250_000
        );
        assert_eq!(names(&downloads), ["Release"]);

        // not asked to: the zips as they are
        std::fs::remove_dir_all(&out).unwrap();
        pack(&exe, &release, &tar, &["-ttar"], &files);
        assert_eq!(run_job(&exe, &job(&tar, false)).0, Ok(out.clone()));
        assert_eq!(
            names(&out),
            [
                "broken.zip",
                "disk1.zip",
                "disk2.zip",
                "disk3.zip",
                "info.nfo"
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_numbered_copy_of_a_split_archive_unpacks() {
        let dir = temp_dir("copy");
        let exe = seven_zip(&dir);
        let src = sources(&dir, 250_000);
        let downloads = dir.join("dl");
        std::fs::create_dir(&downloads).unwrap();
        pack(
            &exe,
            &src,
            &downloads.join("Set.7z"),
            &["-t7z", "-mx0", "-v100k"],
            &["big.bin", "one.txt"],
        );
        // as a second download of them is named
        for n in 1..=3 {
            std::fs::rename(
                downloads.join(format!("Set.7z.00{n}")),
                downloads.join(format!("Set.7z (1).00{n}")),
            )
            .unwrap();
        }
        let job = job(&downloads.join("Set.7z (1).002"), true);
        assert_eq!(run_job(&exe, &job).0, Ok(downloads.join("Set (1)")));
        assert_eq!(names(&downloads.join("Set (1)")), ["big.bin", "one.txt"]);
        // the parts deleted, as asked, and no links left behind
        assert_eq!(names(&downloads), ["Set (1)"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/extract/testdata")
            .join(name)
    }

    #[test]
    fn rar_archives_unpack_split_or_not() {
        let dir = temp_dir("rar");
        let exe = seven_zip(&dir);
        let downloads = dir.join("dl");
        std::fs::create_dir(&downloads).unwrap();
        std::fs::copy(fixture("single.rar"), downloads.join("single.rar")).unwrap();
        let single = job(&downloads.join("single.rar"), false);
        assert_eq!(run_job(&exe, &single).0, Ok(downloads.join("test.bin")));
        assert_eq!(
            std::fs::metadata(downloads.join("test.bin")).unwrap().len(),
            1200
        );

        for i in [1, 2] {
            let name = format!("multi.part{i}.rar");
            std::fs::copy(fixture(&name), downloads.join(&name)).unwrap();
        }
        let multi = job(&downloads.join("multi.part2.rar"), true);
        assert!(multi.archive.is_split(&downloads));
        assert_eq!(run_job(&exe, &multi).0, Err(Failure::MissingParts));
        std::fs::copy(
            fixture("multi.part3.rar"),
            downloads.join("multi.part3.rar"),
        )
        .unwrap();
        let html = downloads.join("LibarchiveAddingTest.html");
        assert_eq!(run_job(&exe, &multi).0, Ok(html.clone()));
        assert_eq!(std::fs::metadata(&html).unwrap().len(), 20111);
        assert_eq!(
            names(&downloads),
            ["LibarchiveAddingTest.html", "single.rar", "test.bin"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_or_locked_archive_fails_and_is_kept() {
        let dir = temp_dir("broken");
        let exe = seven_zip(&dir);
        let src = sources(&dir, 10);
        let downloads = dir.join("dl");
        std::fs::create_dir(&downloads).unwrap();
        let fake = downloads.join("fake.zip");
        std::fs::write(&fake, b"not a zip at all").unwrap();
        assert_eq!(
            run_job(&exe, &job(&fake, true)).0,
            Err(Failure::Failed("7-Zip can't open it as an archive".into()))
        );
        let locked = downloads.join("locked.7z");
        pack(&exe, &src, &locked, &["-t7z", "-psecret"], &["one.txt"]);
        assert_eq!(
            run_job(&exe, &job(&locked, true)).0,
            Err(Failure::Failed("it is password-protected".into()))
        );
        // a single .rar that is cut short isn't waiting for parts
        let cut = std::fs::read(fixture("single.rar")).unwrap();
        std::fs::write(downloads.join("cut.rar"), &cut[..cut.len() / 2]).unwrap();
        let cut = job(&downloads.join("cut.rar"), true);
        assert!(!cut.archive.is_split(&downloads));
        assert!(matches!(run_job(&exe, &cut).0, Err(Failure::Failed(_))));
        // kept, despite delete, and nothing else left
        assert_eq!(names(&downloads), ["cut.rar", "fake.zip", "locked.7z"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancel_stops_it_and_leaves_nothing() {
        let dir = temp_dir("cancel");
        let exe = seven_zip(&dir);
        let src = sources(&dir, 1024 * 1024);
        let downloads = dir.join("dl");
        std::fs::create_dir(&downloads).unwrap();
        let archive = downloads.join("big.7z");
        pack(
            &exe,
            &src,
            &archive,
            &["-t7z", "-mx1"],
            &["big.bin", "one.txt"],
        );
        let job = job(&archive, true);
        // cancelled before 7-Zip got anywhere: stopped at the first look
        job.cancel.store(true, Ordering::Relaxed);
        assert_eq!(run_job(&exe, &job).0, Err(Failure::Cancelled));
        assert_eq!(names(&downloads), ["big.7z"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_worker_reports_each_step() {
        let dir = temp_dir("worker");
        let exe = seven_zip(&dir);
        let src = sources(&dir, 10);
        let downloads = dir.join("dl");
        std::fs::create_dir(&downloads).unwrap();
        let archive = downloads.join("w.zip");
        pack(&exe, &src, &archive, &["-tzip"], &["one.txt", "sub"]);
        let (tx, rx) = std::sync::mpsc::channel();
        let sink = Sink::for_test(tx);
        let mut extractor = Extractor::default();
        let mut cancelled = job(&archive, false);
        cancelled.id = 2;
        cancelled.cancel.store(true, Ordering::Relaxed);
        extractor.submit(cancelled, &sink);
        extractor.submit(job(&archive, false), &sink);
        let mut updates = Vec::new();
        while let Ok(event) = rx.recv_timeout(Duration::from_secs(20)) {
            if let Event::Extract { id, update } = event {
                let done = id == 1 && !update.is_busy();
                updates.push((id, update));
                if done {
                    break;
                }
            }
        }
        assert_eq!(updates.first(), Some(&(2, Extraction::Cancelled)));
        assert_eq!(updates.get(1), Some(&(1, Extraction::Running(0.0))));
        assert_eq!(
            updates.last(),
            Some(&(1, Extraction::Done(downloads.join("w"))))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
