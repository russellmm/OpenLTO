# OpenLTO: plan

**Goal:** a complete LTO backup and restore program with a graphical interface, for Windows and Linux, in Rust and Tauri v2.

**Status (2026-12-30, version 1.3.15):** every planned feature for 1.0 is built. Backups, checks, restores, encryption, copying a tape and continuing on a second tape work on the real drive under Windows. On Linux, backups and checks of up to 221 GB and small restores work on the real drive as well, since 1.3.1. The largest backup so far was 1.90 TB. What's left is mostly testing: see "Before relying on it".

## The short version

- **Tapes use LTFS, the open standard format.** Any LTFS program can read them without OpenLTO. OpenLTO reads and writes LTFS itself, so there's nothing else to install.
- **No tape driver needed.** OpenLTO talks to the drive through the SAS adapter's own driver.
- **One program does everything.** It can start with Windows (or at sign-in on Linux), stay next to the clock after its window is closed, and run scheduled backups.
- **Every file gets a SHA-256 checksum** as it's written, stored on the tape. "Verified" means that OpenLTO read the tape back and compared.
- **A tape can't be overwritten by accident.** OpenLTO checks the serial number right before writing, and only writes after what's there. To erase a tape with files on it, you type its name.
- **Only what needs administrator rights has them.** On Windows, a tape drive takes them, and making previews of files from anywhere doesn't, so a second process without them does that (1.0.8).
- **Backing up and checking don't write your files to any disk,** so SSDs are spared.

## Feature list

**Done** = built and tested. **Partly** = the rest is in the notes. **Not yet** = not built. Where something has only been tried with practice or pretend tapes, it says so.

### Backup

| Feature | State | Notes |
|---|---|---|
| Choose drives, folders, subfolders and single files in a tree, with a search box | Done | |
| Leave out subfolders, folder names anywhere (`node_modules`), and file types | Done | Lightroom's folders count as one type each: `.lrdata` (previews) and `.lrcat-data` (edits) |
| Filter by file size and age; hidden and system files | Done | System files are only those Windows marks as hidden and system. Lightroom marks its folders as system too, and they're backed up |
| Show what's left out and why | Done | |
| Estimate before starting: size, and how much tape it takes | Done | |
| Incremental backups: only what's new or changed, and a tape fills up over time | Done | |
| Several backups on one tape | Done | |
| Saved backups, to run again, change or remove | Done | On the Back up screen since 1.0.16. One whose tape was erased since says so (1.0.15) |
| Verify after writing, or on another day | Done | A backup on several tapes is green once each of them was checked (1.0.13) |
| Large memory buffer, so the tape keeps moving | Done | |
| Many small files, packed together on tape | Done | 47,000 files in about half a minute |
| Quick small backups | Done | Two trips along the tape instead of four (1.0.3) |
| Two copies on two sets of tapes | Done | Not tried with two real tapes in one backup |
| Continue on another tape when one is full | Done | Two real tapes: 47,325 files, 11.5 GB, with a first tape that only seemed full. OpenLTO keeps enough of each tape free for its list of files, and if a tape still ends too soon, the last files go on the next one (1.0.8). Not tried with a tape that's really full |
| Files that other programs have open | Windows | A Windows snapshot. Not tried with Lightroom or Outlook |
| Schedules, "when I insert its tape", and catching up on missed ones | Done | Not tried with a real tape being inserted |
| Encryption (AES-256, done by the drive) | Done | A key can't be used before there's a saved copy of it. It can be saved as a file or printed (printing since 1.0.8) |
| Stop at any point and keep what's finished | Done | |
| After a crash or lost connection, continue with the next backup | Partly | Files saved so far count. The file that was being written starts over |
| Network folders | Partly | As drives that the system has connected, not by address with a password |
| Files from the internet, straight to the tape: models and datasets on Hugging Face, and links to single files | Done | Since 1.1.0. Downloaded into memory and compared with their checksums there. A real tape: one model of 272 MB from Hugging Face, restored, and every file's checksum compared with Hugging Face's (2026-12-25). Since 1.1.1, the tape starts as soon as the download can stay ahead of it. Files larger than the memory go to the tape in pieces: two of 101 GB, on a real tape (2026-12-25) |
| Folders on other websites, and links that need a password | Not yet | |
| Split a file that's larger than a tape | Not yet | |
| Permissions, owners, links, extra streams and attributes | Not yet | Files, folders and dates are kept. Links that another program put on a tape are restored on Linux, if they stay in the folder you restore to |
| Snapshots on Linux (Btrfs, LVM, ZFS) | Not yet | |
| Store identical files only once | Not yet | |
| Commands to run before and after a backup | Not yet | |
| Images of whole disks | Not planned | |

### Restore

| Feature | State | Notes |
|---|---|---|
| Look through any backup or tape without putting a tape in | Done | |
| Search every file on every tape by name, type, tape or folder | Done | |
| Restore a backup, a folder or a single file, also as it was on an earlier date | Done | |
| Pick files on the Files screen or the Restore screen: both show what's picked | Done | Since 1.3.5. Nothing is picked twice |
| To the original place or another folder | Done | Windows folders can't be restored to their original place from Linux, and the other way around |
| If a file exists: skip, replace, keep both, or keep the newer one | Done | |
| Every restored file is verified | Done | |
| Files are read in the order they're on the tape | Done | |
| Says which tapes are needed, and asks for them | Done | |
| Read LTFS tapes from any program | Done | |
| Restore from tapes written by Uranium Backup | Done | Tried with version 9.8.3 |
| Small previews of photos and videos | Done | From the originals, or from the tape during a check. Tried with 29,000 photos and videos from a real tape, 19,000 of them raw photos (2026-12-27). H.264 videos that the system can't open, such as the 10-bit 4:2:2 ones of many cameras, are decoded by OpenLTO itself since 1.3.12: `crates/service/src/previews/h264.rs`. Tried with 649 of those. Linux makes them for common picture types and H.264 videos in MP4 or MOV files. On Windows, a process without administrator rights makes them (1.0.8) |
| Check every file on a tape without restoring | Done | |
| Verify a backup later, without reading the rest of the tape | Done | Since 1.3.8. "Verify" on the Back up screen reads what one backup still needs, and "Verify now" on the Tapes screen does that for a whole tape |
| See whether a tape is verified | Done | Since 1.3.8, in the list of tapes: yes, partly or not yet |
| Get files back from a damaged tape, or one without a list of files | Partly | Uses the second list on the tape, and passes over damaged files |
| Use a tape as a drive letter or folder | Not planned | |

### Tapes

| Feature | State | Notes |
|---|---|---|
| Recognizes a tape: its own, other LTFS, blank, a cleaning cartridge, a test, or unknown | Done | |
| Erase, name, eject | Done | |
| Rename a tape without erasing it | Done | Since 1.0.11. The chip gets the new name if the tape is in the drive, and the list of files on the tape with the next backup |
| List of all tapes, with contents, free space, grade, where it's kept and notes | Done | |
| Add a tape that OpenLTO doesn't know, from the tape alone | Done | A complete recovery on another PC hasn't been tried |
| How each tape does over time, with warnings and reminders | Done | |
| A grade for each tape from all its recent jobs, and a list with the best one first | Done | Every kind of job counts since 1.0.6. The limits are from HP and from published measurements (1.2.0): `crates/service/src/quality.rs` says which. A tape that was taken off the list stays in it, under its serial number (1.0.8) |
| Copy one tape to another, through memory or a folder | Done | Real tapes: 47,322 files, 11.5 GB |
| How much room each file, backup and tape takes after the drive compresses it | Done | Since 1.2.3. Exact for a tape, counted by the drive for a backup, and an estimate for a file: `crates/engine/src/shrink.rs` |
| Files on two tapes, and which files are safe to delete | Done | OpenLTO never deletes them itself |
| Printed labels and a list of contents | Done | Without barcodes: a single drive has no use for them |
| Practice tapes, which are folders that behave like tapes | Done | |
| Tapes with blocks of 512 or 256 KB, also in Linux behind Thunderbolt | Done | Since 1.3.1. Linux moves at most 256 KB at once there; larger blocks go through the driver of an LSI SAS2 card: `crates/bridge/src/large.rs`. No measurable difference in speed on LTO-6 (2026-12-26) |
| Sets of tapes with rotation and dates when they may be reused | Not yet | |
| Write-once (WORM) tapes | Not yet | |
| Turn an LTFS tape back into a regular one | Not yet | |

### Drive

| Feature | State | Notes |
|---|---|---|
| Temperature, errors, hours of use and the drive's warnings in plain English | Done | |
| Rewritten, retries and corrected on Overview while a job runs | Done | Since 1.3.6. OpenLTO asks the drive every 30 seconds, and the numbers are for that job and the tape in the drive. Asking doesn't slow the drive down: 165 MB/s all the way through 1.90 TB (2026-12-27) |
| The drive's warnings (TapeAlert) during every job, kept with the job and in the tape's history | Done | Since 1.2.2. Many are gone once the tape is out, so OpenLTO asks every 30 seconds and at the end |
| Whether the drive or a tape was ever too hot | Done | Since 1.2.2, from the records that they keep themselves |
| The last known condition of the tape in the drive | Done | |
| Cleaning: says when it's needed, and follows it | Done | |
| Quick check, full test with speeds, and a report to save | Done | The report includes how each tape did lately |
| Start with Windows, start minimized, and keep running when the window is closed: each on its own | Done | Since 1.3.15. Before, one setting was for all of it. On Linux, the first one is "Start when I sign in" |
| The day of the build next to every version number | Done | Since 1.3.3. `VERSION` in `crates/engine/src/lib.rs`; the build scripts set `OPENLTO_BUILT` |
| Temperature of the SAS card | Done | Also while the tape drive is off. Windows: LSI SAS2 cards (since 1.0.10). Linux 7.3 or newer: from the driver's own sensor in `/sys`, without root (since 1.3.2) |
| The drive's readings for other programs, such as a hardware monitor | Done | Since 1.3.13. A program that asks the drive during a backup could catch the news about a failed write, which the drive only gives once. So as long as OpenLTO has the drive open, a small text file says so, with the temperature, warnings and history that OpenLTO heard: `crates/bridge/src/share.rs`. No extra commands go to the drive |
| Stops a job if the drive gets too hot | Done | At 57 °C, which is OpenLTO's own limit (HP has none for LTO-6, and wants LTO-5 drives below 65 °C), or when the drive itself warns. It says so in the window from 55 °C |
| More than one drive | Not yet | |
| Tape libraries and autoloaders | Not planned | |
| Firmware updates | Not planned | HPE's own tool does that |

### Everything else

| Feature | State | Notes |
|---|---|---|
| Progress of a running job: speed, elapsed time, time left, the file it's at, and the download | Done | The file since 1.2.1. Since 1.3.7, the average speed, and the time left for copying and verifying, by the average and by the last 30 seconds. Since 1.3.10, the elapsed time, and how long each job took in the history. After a job, Overview only shows the numbers of that job. The totals for all tapes are on the Files screen |
| History of every job, with the files that had problems | Done | |
| Icon next to the clock, and messages when something is finished or needs you | Done | On Linux since 1.0.4 |
| Keeps the computer awake during a job | Done | On Linux since 1.0.4 |
| Help: how OpenLTO and LTO tapes work, with a search | Done | 34 topics, written in plain English (since 1.2.0) |
| Light and dark | Done | |
| Shows how much space OpenLTO's data takes, and moves it to another drive | Done | About 0.3 KB for each file on tape, since the lists are compressed (1.0.14) |
| Windows and Linux on the same computer use the same data | Done | In real use from both since 2026-12-26 |
| Lists as spreadsheets | Done | |
| Setup file for Windows; `.deb` and `.tar.gz` for Linux | Done | Since 1.3.14, the setup file is a regular installer, made with Inno Setup (`packaging/windows/openlto.iss`). Before, OpenLTO installed itself. `tools/check-setup.sh` installs, opens, updates and removes a stand-in for real |
| A signed setup file for Windows | Not yet | Without a signature, Windows may warn about the download. That takes a certificate |
| Command line | Partly | Formatting, backing up, listing, checking, restoring, and the drive's health |
| Finish safely when the power goes out (UPS) | Not yet | |
| Email reports | Not yet | |
| Automatic copy of OpenLTO's own data | Not yet | The tapes have everything needed to get files back |

## Before relying on it

Tests with a real drive and real tapes:

- [x] Copy a real tape to another one, and restore from the copy (2026-12-24).
- [x] Continue a backup on a second real tape, restore it from both, and restore a folder from the first one alone (2026-12-24). The first tape only seemed full: `PRETEND_FULL_AFTER` in `crates/service/examples/window-server.rs`.
- [x] A backup of 11.5 GB with 1.0.8, verified, and 5 GB of it restored and compared (2026-12-24).
- [x] A model straight from Hugging Face to a real tape, restored and compared (2026-12-25).
- [x] Two models in one backup, 65 GB, verified. Nothing of them was written to a disk (2026-12-25).
- [x] A model of 114 GB, more than fits in the memory for downloads, verified. Nothing of it was written to a disk (2026-12-25).
- [x] A model of 510 GB with two files of 101 GB, which are larger than the memory for downloads. Verified, and nothing of it was written to a disk (2026-12-25).
- [x] The earlier start of 1.1.1 with a quick connection, on a real tape: writing began after a minute and a half instead of four and a half (2026-12-25).
- [x] A tape written on Linux with blocks of 512 KB, read on Windows: a file of 1.3 GB restored and verified (2026-12-26).
- [x] A backup of 1.90 TB, 31,322 files, verified later on the same day with "Verify": 3.2 hours, no problems and no retries (2026-12-27).
- [ ] A tape written on Windows, read on Linux.
- [ ] A slow connection that lets the memory run empty, on a real tape.
- [ ] Two copies of a backup on two real tapes.
- [ ] Fill a whole real tape. That shows when the drive says it's almost full, and whether the list of files still fits.
- [ ] Get everything back on a PC without OpenLTO's own data, from the tapes alone.
- [x] The real drive under Linux, started directly and not in WSL (2026-12-26, 1 GB with each block size).
- [x] A long job under Linux: a backup of 221 GB, verified in 52 minutes (2026-12-26).
- [ ] Files from the internet to a real tape under Linux.
- [ ] Schedules with a real tape, and open files with Lightroom.

## The drive OpenLTO is built with

An HP StoreEver LTO-6 Ultrium 6250 (half-height SAS, firmware 35GD) on an LSI SAS2308 card. The card is in an external Thunderbolt enclosure, so the drive can disappear in the middle of a job, and OpenLTO has to survive that.

The drive's rated speed is 160 MB/s, and below 54 MB/s it can't keep the tape moving: it stops, backs up and restarts, which is slow and wears the tape.
At full speed, a 2.5 TB tape takes about 4.3 hours to write, and about as long again to verify.

### What the drive can do (HP manuals, volumes 1, 3 and 4)

- Holds 2.5 TB per LTO-6 tape before compression. Reads and writes LTO-6 and LTO-5, and rejects LTO-1 to LTO-3. LTO-4 is read-only: the drive says so itself.
- Splits LTO-6 tapes into up to four partitions and LTO-5 into two. LTFS needs two. LTO-4 has none, so it can't hold LTFS.
- Encrypts in hardware with AES-256, and can drop the key when the tape is unloaded.
- Checks a CRC on every block if asked. It has no append-only mode: the setting exists and can't be changed (checked 2026-12-23).
- Reports tape and drive health, tape history, the 64 TapeAlert warnings, and the chip inside each cartridge.
- Reaches any file in about 50 seconds on average, 99 at most, once the tape is loaded.

## Safety rules

These are requirements, each with its own automatic test.

1. **Nothing unrecognized is ever overwritten.** To reuse a tape holding unknown data, you type its name. There's no "always allow" option.
2. **The tape is checked at the moment of writing**, by its cartridge serial number, not only when it's inserted.
3. **OpenLTO itself refuses to write anywhere but the end of the data**, and asks the drive where it is before the first write. Drives that can refuse overwrites on their own are told to. This LTO-6 can't (checked 2026-12-23).
4. **A tape isn't called good until its index is written and read back.** Each backup writes an index at the end; long ones write extra ones along the way.
5. **"Verified" means read back from tape.** Only that is green. A backup that was only written says "Backed up, not verified", in orange.
6. **A skipped or unreadable file is never hidden:** the result says how many files had problems, and each one is listed.
7. **The tape is the truth, the catalog is a copy.** Losing the PC loses no backups.
8. **A lost encryption key means lost data**, so the key backup can't be skipped.
9. **A tape can't make OpenLTO write outside the folders it should**, whatever its files, links or serial number say.
10. **No job writes with a drive that needs cleaning now**, or with a cleaning cartridge inside. Every job passes this check first.

## How it's built

```
 Window (Tauri) ─── what it can ask for (crates/service) ─── backups and restores (crates/engine)
                                                                      │
                                          websites (crates/web) ──────┤
                                                                      │
 Command line ────────────────────────────────────────────── LTFS (crates/ltfs) ─── drive (crates/drive) ─── SCSI (crates/scsi)
```

| Part | Choice | Why |
|---|---|---|
| Interface | Tauri v2 with plain HTML, CSS and JavaScript | One interface for both systems |
| Rights | On Windows, the window runs as administrator, approved once during setup. The installer makes the Task Scheduler entry for that, which only runs when OpenLTO is opened. For starting at sign-in, OpenLTO is in Windows' usual list of startup apps. Until 1.3.13, OpenLTO made both entries itself and renewed one at every start, and Microsoft Defender removed it for that kind of behavior on one computer (2026-12-28). On the same computer, Defender left 1.3.14 alone when it started at sign-in (2026-12-29). On Linux, a rule in the package lets whoever is signed in use the tape drive | One program, without a separate helper or service. For previews, it starts itself a second time without those rights. For blocks of 512 KB in Linux behind Thunderbolt, a second copy with root's rights passes on blocks and nothing else, while a job needs it (1.3.1) |
| Drive access | SCSI commands sent directly: `SCSI_PASS_THROUGH_DIRECT` on Windows, `SG_IO` on Linux | Nearly all the drive code is shared |
| Tape format | Our own LTFS 2.4 code, checked both ways against the standard LTFS program | The existing LTFS source has no supported Windows version, and it's a mounted file system, not a streaming backup |
| List of files | SQLite, made from the tapes' own lists | Fast search over a million files, and nothing is lost if it's gone |
| Downloads | `ureq` with `rustls`, over eight connections into memory. The backups only know "a file from somewhere" | Nothing is ever saved on a disk, and other kinds of websites can be added |
| Previews | What the system can open, and a small H.264 decoder of our own for one picture of a video | Windows can't open 10-bit 4:2:2, and you shouldn't have to install a codec for it |
| Virtual tape | A file that behaves like the drive, including its errors | Most of the program is built and tested without wearing out tapes |

### What a tape looks like

```
/OpenLTO/<backup>/<date and time, full or incremental>/D/Pictures/...   your files, as they are
```

- What an incremental backup continues, and which files are gone, is in attributes in the tape's own list of files.
- Files are plain files. In any LTFS program you can open the folder and copy them out.
- Checksums use the standard `ltfs.hash.sha256sum` attribute, so other software understands them.
- Windows permissions and streams have no place in LTFS. If OpenLTO keeps them some day, they need a file of their own on the tape.
- LTFS lets several files share one tape block, which is how small files get packed.

## No tape driver

Windows normally wants a tape driver, and HPE's dates from 2020. OpenLTO's first choice is to use none:

1. **Driverless (first choice).** Microsoft allows a program to send SCSI commands straight to the adapter's driver when no tape driver has claimed the device.
   Linux has the same thing built in (`sg`). OpenLTO then does the few things a tape driver would: locking the drive, noticing it come and go, timeouts and error handling.
   The drive stays under "Other devices" in Device Manager with a question mark, which is harmless.
2. **HPE's driver (fallback).** HPE has a signed Windows driver for this drive. OpenLTO will work with it installed too, since HPE's StoreOpen and diagnostics may need it.
3. **A driver of our own (not planned).** It could be written, but with Secure Boot on, Windows only loads drivers signed by Microsoft. That means a paid certificate and a submission for every release,
   and a bug could crash the whole PC. It would add nothing OpenLTO needs, so it's only worth it if both options above fail.

The adapter's own driver is still required.

**Result (2026-12-23):** driverless works. The drive answered every command OpenLTO sent, and the adapter moves up to 1 MB at a time, so 512 KB blocks fit.
Windows allows this for administrators only, so OpenLTO runs as one.

## Screens

**The bar:** beautiful, and easy to use without a manual.

- The everyday jobs (back up a folder, find and restore a file) take a few obvious steps. Everything technical is one level deeper.
- The window always says what's happening and what to do next, in plain English.
- Every screen is looked at with real data, in light and dark, before it's called done.

1. **Overview:** the running job, and how the backups, the drive and the tapes are doing. It only informs.
2. **Back up:** the saved backups, to run them again or change them, and new ones: what, to which tape, and when.
3. **Restore:** by backup or by tape, and what was picked.
4. **Files:** every file on every tape, by folder, with previews.
5. **Tapes:** the list, with each tape's condition and history.
6. **Drive:** its health, and the tape in it.
7. **Tools:** recovering old tapes, checking and testing, cleaning, freeing up disk space, and a report.
8. **Activity:** everything OpenLTO has done.
9. **Settings.**
10. **Help:** how OpenLTO and LTO tapes work.

## Risks

| Risk | Plan |
|---|---|
| The Thunderbolt link drops | The list of files is saved every 32 GB, and the next backup continues from there. |
| Two programs use the drive or the data at once | OpenLTO says who has it, and stops |
| The drive runs hot in the enclosure | OpenLTO watches the temperature and stops a job at the limit. Fans on the drive and the card help a lot |
| Wearing out tapes in testing | Virtual tapes for nearly everything, and small tests on real ones |

## Tapes from Uranium Backup

Uranium Backup writes tapes in a format of its own, which isn't published. OpenLTO can list them and restore from them, and never writes to them. It was tried with real tapes from version 9.8.3, with up to 149,000 files on one tape.

## Decisions

1. **LTFS as the format.** The tapes stay readable without OpenLTO. It also means LTO-5 and newer only.
2. **No tape driver.** Works, so neither HPE's driver nor one of our own is needed.
3. **No helper to install or start, and no background service.**
4. **OpenLTO never deletes your files.** It only says which ones are safe on two tapes.
5. **License: GPL 3.0.** HPE's LTFS source (LGPL 2.1) is only a reference, with no code copied.

## Sources

- HP LTO Ultrium 6 Technical Reference Manual, volumes [1](https://docs.oracle.com/cd/E38452_01/en/LTO6_Vol1_E1_D7/LTO6_Vol1_E1_D7.pdf), [3](https://docs.oracle.com/cd/E38452_01/en/LTO6_Vol3_E1_D20/LTO6_Vol3_E1_D20.pdf) (SCSI commands) and [4](https://docs.oracle.com/cd/E38452_01/en/LTO6_Vol4_E1/LTO6_Vol4_E1.pdf) (specifications)
- [LTFS Format Specification 2.4](https://www.snia.org/sites/default/files/technical-work/ltfs/release/SNIA-LTFS-Format-2.4.0-TechPosition.pdf) (SNIA) and the [LTFS reference project](https://github.com/LinearTapeFileSystem/ltfs)
- [Microsoft: SCSI pass-through](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntddscsi/ni-ntddscsi-ioctl_scsi_pass_through_direct)
