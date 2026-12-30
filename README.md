# OpenLTO

**Back up to LTO tape, and get your files back, without the headaches.** OpenLTO is a backup and restore program for Windows and Linux. Pick your folders, pick a tape, and it does the rest. Then it reads everything back to make sure it's right.

https://github.com/user-attachments/assets/335cd7fb-0974-4242-9032-71e5bf3d2536

*An introduction, about two minutes long. If it doesn't play here, [open the video file](docs/OpenLTO-introduction.mp4). The files, tapes and drive in the video and the pictures are made up.*

![The Overview screen](docs/pictures/overview.png)

## Why OpenLTO

- **Your tapes stay readable without it.** OpenLTO writes LTFS, the open standard format. Your files are plain files in plain folders, and any LTFS program can open them.
- **No tape driver to install.** OpenLTO talks to the drive directly, so an old or missing driver doesn't matter.
- **"Verified" means verified.** Every file gets a SHA-256 checksum. A backup is only green after OpenLTO has read it back from the tape and compared it.
- **It won't erase the wrong tape.** OpenLTO checks a tape's serial number right before writing, and only writes after what's already there. To erase a tape with files on it, you have to type its name.

## What it can do

### Back up

![Choosing what to back up](docs/pictures/choose.png)

- Choose drives, folders and single files. Leave out subfolders, folder names, file types, large files or old files. You can always see what's left out, and why.
- See how much it is, and about how much tape it takes, before you start.
- Run a saved backup again, and only new and changed files are added. A tape fills up over time, and can hold several different backups.
- Continue on another tape when one is full. OpenLTO keeps enough of each tape free for its list of files, so each one can still be read on its own.
- Keep a second copy on another tape, and see at a glance which copy is behind.
- Verify a backup right away, or write it today and click "Verify" another day. OpenLTO then only reads what hasn't been verified yet, and always shows which backups and tapes are verified.
- Set a schedule, or have a backup start when you insert its tape.
- See at a glance which backups need attention, and when the next one runs.
- While a backup runs, see its current and average speed, how long it has been running, the time left for copying and for verifying, and the file it's at. OpenLTO also shows how much the drive has to rewrite, retry and correct.
- When it's done, see its files, size and time at a glance. The history shows how long each job took.
- Back up files that other programs have open, such as Lightroom catalogs (Windows).
- Lightroom's previews and edits each count as one file type, so you can leave out the previews and keep the edits.
- Encrypt a tape with AES-256. The drive does the work, so it's just as fast. You can save the key as a file or print it.

![Your saved backups, ready to run again](docs/pictures/saved.png)

![A backup in progress](docs/pictures/backing-up.png)

### Back up straight from the internet

![A model from Hugging Face, among the folders of a backup](docs/pictures/internet.png)

AI models are large, rarely change, and can disappear from the internet. OpenLTO writes them to tape without ever saving them on your disks.

- Add models and datasets from [Hugging Face](https://huggingface.co): search by name or paste a link. They show up among your folders, and you can uncheck the files you don't need.
- Add any other file you have a link to, such as a disc image.
- Files are downloaded into memory and compared with their checksums there. Only then do they go to the tape. Hugging Face has a checksum for every file. For other links, paste one in if the website lists it.
- The tape starts as soon as your connection can keep up with it. If your connection is slower, OpenLTO fills up memory first, so the tape doesn't stop and start all the time. You choose how much memory it may use.
- If the connection breaks, the download picks up where it stopped.
- Run the backup again, and only new and changed files are downloaded.
- For models that need permission, enter your Hugging Face token in Settings. It's only sent to Hugging Face.

![Finding a model](docs/pictures/internet-find.png)

### Find and restore

![The Files screen, with previews of photos](docs/pictures/files.png)

- Look through every file on every tape, without putting a tape in. Search by name, type, tape or folder.
- See small previews of your photos and videos, including 10-bit H.264 from cameras, which Windows itself can't show. If the originals are gone, OpenLTO makes them from the tape while it checks it.
- See how large your files are, and how much of the tape they take after the drive has compressed them.
- See which tapes a file is on, how many versions there are, and where you keep each tape.
- Restore a whole backup, a folder or a single file, to where it was or somewhere else.

![Choosing what to restore](docs/pictures/restore.png)

### Look after your tapes and your drive

![The list of tapes](docs/pictures/tapes.png)

- Each tape gets a grade, from Excellent to Poor, based on how much the drive had to rewrite and how often it had to retry. The limits come from HP's figures and from published measurements: under 1% rewritten is excellent, over 5% is more than it should be, 20% is poor, and about one retry for every TB is normal. Every backup, check, restore and test counts, without any extra work for the drive.
- Compare all your tapes, with the best one at the top. A tape you remove from your list stays there under its serial number.
- Rename a tape at any time, even if it isn't in the drive. OpenLTO goes by serial numbers, so your files and backups aren't affected.
- See how a tape does over the years, and get a warning when it's doing worse than usual.
- Get a reminder when a tape hasn't been checked in a long time.
- See the drive's own warnings during every job, in plain English and with what to do about them. They stay with the job and in the tape's history. If the drive gets too hot, OpenLTO stops safely.
- Watch the drive's temperature, errors and hours of use, and know when it needs cleaning. OpenLTO also shows how warm the SAS card is, even while the drive is off. On Windows, that works with LSI SAS2 cards. On Linux, it takes Linux 7.3 or newer and an LSI or Broadcom card.
- Other programs on your computer, such as a hardware monitor, can show the drive's temperature and warnings during a job without getting in the way of it. [How that works](crates/bridge/src/share.rs) is described for developers.
- Test a tape or the drive, and measure the speed.
- Copy a tape to another one and verify it, even with only one drive. The files can wait in memory in between, so your SSD is spared.
- Print labels and a list of what's on a tape.
- Find out which files on your computer are verified on two tapes, so you can safely free up space. OpenLTO never deletes them itself.

![How a tape has done over time](docs/pictures/health.png)

![All tapes, with the best one at the top](docs/pictures/compare.png)

| The drive and the tape in it | Tools | Light colors |
|---|---|---|
| ![The Drive screen](docs/pictures/drive.png) | ![The Tools screen](docs/pictures/tools.png) | ![The Overview screen in light colors](docs/pictures/light.png) |

### Recover old tapes

- Add any LTFS tape, from any program, and restore files from it.
- Restore files from tapes written by **Uranium Backup** (tried with version 9.8.3), or copy such a tape to a regular LTFS tape.

### Learn how it works

![The Help screen](docs/pictures/help.png)

The Help screen explains OpenLTO and LTO tapes in plain English: what "Verified" means, what the grades say about a tape, how warm a drive may get, why the tape stops and winds, how to store tapes, and more. You can search it, and it works without an internet connection.

### Use it in Windows and Linux

Settings shows how much space OpenLTO's own data takes (about 300 MB for a million files on tape), and lets you move it to another drive. If your computer runs both Windows and Linux, both can use the same data. Keep OpenLTO up to date on both: an older version doesn't open what a newer one wrote. A second OpenLTO can't open it at the same time, so nothing gets mixed up.

Tapes work in both as well. Linux may limit a drive that's connected through Thunderbolt to blocks of 256 KB, while tapes are usually written with blocks of 512 KB. For those tapes, turn on **Allow 512 KB blocks on Linux** in Settings. That needs an LSI SAS2 card. Or choose 256 KB blocks for new tapes: they work everywhere, and on an LTO-6 drive they were just as fast.

## What you need

- **An LTO-5 or newer drive.** LTFS needs tapes with two partitions, and those started with LTO-5.
- **A SAS or Fibre Channel card for the drive,** with its normal Windows or Linux driver. The tape drive itself doesn't need one.
- **Windows 10 or 11, or Linux** with WebKitGTK 4.1, such as Ubuntu 24.04 or newer.

OpenLTO was built and tested with one drive, an **HP StoreEver LTO-6 Ultrium 6250** on an LSI SAS2308 card. Other LTO-5 and later drives use the same commands and should work, but they haven't been tried yet. Start with a tape you don't need.

No drive yet? OpenLTO has practice tapes, which are folders on your computer that behave like real tapes.

## Install

**[Download OpenLTO](https://github.com/russellmm/OpenLTO/releases/latest)** for Windows or Linux, or [build it yourself](#build-it-yourself).

**Windows:** run `OpenLTO-Setup.exe` and follow the steps. The setup file isn't signed, so Windows may warn you about it. If it does, choose **More info**, then **Run anyway**.

- Windows only lets administrators use a tape drive, so it asks for permission once, during setup. After that, OpenLTO opens without asking. Previews of your photos and videos are made by a separate process without those rights.
- In Settings, you choose whether OpenLTO starts with Windows, whether it then starts minimized, and whether it keeps running when you close its window. Automatic backups need OpenLTO to be running, so turn on **Start with Windows** and **Keep OpenLTO running when I close its window** for those.
- To update, close OpenLTO and run the newer setup file. If its icon is next to the clock, quit it from the icon's menu first.
- To remove it, use **Installed apps** in Windows' settings. Your list of tapes and backups stays.

**Linux (Ubuntu 24.04 or newer):** download the `.deb`, open a terminal in that folder, and install it:

```
sudo apt install ./openlto_*_amd64.deb
```

It also lets whoever is signed in at the computer use the tape drive, so OpenLTO doesn't need administrator rights. The one exception is the setting for 512 KB blocks: for that, a small part of OpenLTO runs as root while it uses such a tape, and only passes blocks to and from the tape drive. For other systems, there's a `.tar.gz` with the same files and a short README.

### Build it yourself

You need [Rust](https://rustup.rs). On Linux, you also need the [libraries for Tauri](https://v2.tauri.app/start/prerequisites/).

```
cargo build --release -p openlto-app
```

The program is `target/release/openlto-window` (`openlto-window.exe` on Windows). To make the downloads yourself, use `tools/build-windows.sh` (in Git Bash, with [Inno Setup](https://jrsoftware.org/isinfo.php) 6.7 or newer) and `tools/build-linux.sh`. If Windows is on the same computer, `tools/build-windows-on-linux.sh` builds the setup file from Linux. They put the setup file and the packages in the `dist` folder. To run the tests, which use pretend tapes and never touch a real drive:

```
cargo test --workspace
```

To check the window on Windows (that every screen shows up at different sizes, and that things that once went wrong still work):

```
cargo build --release -p openlto-service --example window-server
node tools/check-screens.mjs
node tools/check-window.mjs
```

There's also a command line: `cargo run --release -p openlto-cli -- help`.

## Good to know

- **It's new.** Backups, checks and restores work on the real drive, and so does encryption. So does copying one tape to another, and a backup that continues on a second tape, both tried with 47,000 files. For that last test, the first tape only seemed full: filling a whole real tape is still to come. The largest backup so far was 1.90 TB on one tape, copied and verified without problems. Making two copies of a backup on two tapes has only been tried with pretend tapes. Keep another copy of anything important.
- On Linux, OpenLTO has worked with the real drive since 1.3.1, tried with backups of up to 221 GB and small restores. A tape written on Linux has been read on Windows. Taking one from Windows to Linux hasn't been tried yet. Files that other programs have open, and previews of raw photos and some videos, only work on Windows.
- Permissions, links and extended attributes aren't saved yet, only files, folders and their dates. Links that another program put on a tape can be restored on Linux.
- Files from the internet: with a plain link, the website has to say how large the file is, and OpenLTO can only be sure of the contents if you paste in a checksum. It takes links to files, not whole websites. If you keep a second copy, the files are downloaded twice. Your Hugging Face token is saved with OpenLTO's other data on your computer. On a real tape, it's been tried with a model of 510 GB, including two files of 101 GB that were larger than the memory for downloads. A slow connection is still to come.
- OpenLTO works with one drive at a time, and not with tape libraries or autoloaders.
- Tape encryption keys are yours to keep. If you lose a key, the tapes that use it can't be read anymore, so OpenLTO makes you save a copy before you can use it.

[PLAN.md](PLAN.md) lists every feature and whether it's done, how OpenLTO is built, and what's next.

## License

OpenLTO is free software under the [GNU General Public License, version 3](LICENSE). You may use, change and share it. If you share a changed version, you have to share its source code under the same license. OpenLTO comes without any warranty. The libraries it's built with have licenses of their own, and each download comes with a list of them.
