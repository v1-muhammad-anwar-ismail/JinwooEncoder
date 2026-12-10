# JinwooEncoder - Desktop GUI & CLI Anime Encoder (Windows & Linux)

Encoder ringan berbasis **Rust + FFmpeg** sebagai alternatif cepat dan hemat RAM dari HandBrake, dirancang khusus untuk workflow anime & anime movie (H.264 8-bit & HEVC/H.265 10-bit untuk MP4 Hardsub ID dan MKV MultiDub/MultiSub).

## 1. Fitur Utama

- **Dual Platform (Windows 10/11 & Linux X11/Wayland)** dengan antarmuka GUI gelap cyan yang responsif dan mode CLI opsional.
- **Multi-Template & Multi-Output**: Centang 1 atau beberapa template sekaligus (misal `MP4 + MKV (H.264)` atau `MP4 + MKV (H.265 10-bit)`):
  - **Anime Episode MP4 / MKV (H.264)**: `x264 High`, `faster`, `tune animation`, `CRF 22` (MP4) / `CRF 23` (MKV).
  - **Anime MP4 / MKV HEVC / H.265 10-bit**: `x265 Main10 (yuv420p10le)`, `superfast`, `tune animation`, `no-sao=1`, `aq-mode=2:aq-strength=0.6`, `bframes=4`, `ref=2`, `max-merge=1`, `-tag:v hvc1` (MP4).
  - **Anime Movie MP4 / MKV (H.264)** & **Anime MKV Smart Remux (Instan)**.
  - Semua template MKV otomatis memberi track name video **`"JinwooStream"`**, mengurutkan audio **`Indonesian -> Japanese -> English`**, menyalin semua subtitle dengan default **`Dubtitle`/`Bahasa Indonesia`**, serta meminta konfirmasi jika ada audio bahasa lain.
- **Live Queue**: Tambah file/folder di tengah proses, ubah output path via dialog OS, geser urutan, **Pause/Resume** proses FFmpeg (`NtSuspendProcess`/`NtResumeProcess` di Windows, `SIGSTOP`/`SIGCONT` di Linux), **Edit**, **+ Output**, atau **Batalkan**.
- **When Done**: Dropdown otomatis (`Do nothing` default, `Shutdown`, `Sleep`, `Hibernate`, `Lock System`, `Log off`, `Quit JinwooEncoder`) dengan hitung mundur pengaman 15 detik.

## 2. Cara Menjalankan

### Windows 10/11
1. Unduh `JinwooEncoder-windows-x86_64.zip` (atau `jinwoo-encoder-windows-x86_64.exe`) dari halaman **GitHub Releases**.
2. Taruh `ffmpeg.exe` dan `ffprobe.exe` di folder yang sama (atau di Windows `PATH`).
3. Jalankan `jinwoo-encoder.exe`, atau pasang shortcut Desktop & Start Menu lewat:
   ```powershell
   .\jinwoo-encoder.exe --install-desktop
   ```

### Linux (Ubuntu, Pop!_OS, Fedora, Arch, CachyOS, Mint)
1. Install FFmpeg melalui package manager distro Anda:
   - Ubuntu / Pop!_OS / Mint: `sudo apt update && sudo apt install ffmpeg`
   - Fedora: `sudo dnf install ffmpeg` (aktifkan RPM Fusion)
   - Arch / CachyOS / EndeavourOS: `sudo pacman -S ffmpeg`
2. Unduh `JinwooEncoder-linux-x86_64.tar.gz` dari halaman **GitHub Releases**, ekstrak, lalu jalankan:
   ```bash
   chmod +x jinwoo-encoder install.sh
   ./install.sh
   ```
   Setelah itu **JinwooEncoder** langsung muncul di Application Menu dan Desktop Linux Anda.

## 3. Mode CLI (Opsional)

```bash
# Encode MP4 H.264 atau H.265 10-bit
jinwoo-encoder mp4 "/path/to/Ep01.mkv"
jinwoo-encoder mp4 "/path/to/Ep01.mkv" --codec h265

# Encode MKV H.265 10-bit (urutan ID -> JP -> EN, buang audio lain)
jinwoo-encoder mkv "/path/to/Ep01.mkv" --codec h265 --extra-audio exclude

# Remux MKV instan
jinwoo-encoder mkv "/path/to/Ep01.mkv" --remux
```

## 4. Build dari Source

```bash
cargo test --locked
cargo build --release --locked
```

> Catatan: Repository ini mengecualikan biner `ffmpeg`, `ffprobe`, file video, sisa `target/`, dan file sensitif (`.env`, `config.json`, key). Biner siap pakai diunggah melalui GitHub Releases.
