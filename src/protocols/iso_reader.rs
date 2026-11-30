use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

const SECTOR_SIZE: u64 = 2048;
/// Copy buffer for extraction: large enough to stream multi-GB WIMs at disk speed.
const COPY_BUF_SIZE: usize = 1024 * 1024;

/// Receives extraction progress. All methods default to no-ops so callers only implement what
/// they need; `is_cancelled` lets long extractions (multi-GB Windows ISOs) be aborted cleanly.
pub trait ProgressSink: Send + Sync {
    fn set_total(&self, _bytes: u64, _items: u64) {}
    fn begin_item(&self, _name: &str) {}
    fn add_bytes(&self, _n: u64) {}
    fn finish_item(&self) {}
    fn is_cancelled(&self) -> bool {
        false
    }
}

/// Progress sink that ignores everything.
pub struct NoProgress;
impl ProgressSink for NoProgress {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IsoFileEntry {
    pub path: String,
    pub size: u64,
    pub is_dir: bool,
    #[serde(skip)]
    pub locator: FileLocator,
}

#[derive(Debug, Clone)]
pub enum FileLocator {
    Directory,
    SingleExtent { offset: u64, length: u64 },
    MultiExtent(Vec<(u64, u64)>),
    Inline(Vec<u8>),
}

impl Default for FileLocator {
    fn default() -> Self {
        Self::Directory
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IsoInspectionResult {
    pub filename: String,
    pub format: String, // "UDF" | "ISO9660+Joliet" | "ISO9660"
    pub volume_label: String,
    pub detected_os: String, // "windows" | "ubuntu" | "debian" | "fedora" | "arch" | "alpine" | "linux_generic" | "unknown"
    pub file_count: usize,
    pub total_size: u64,
    pub detected_boot_files: DetectedBootFiles,
    pub sample_files: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DetectedBootFiles {
    pub kernel: Option<String>,
    pub initrd: Option<String>,
    pub bcd: Option<String>,
    pub boot_sdi: Option<String>,
    pub boot_wim: Option<String>,
    pub install_wim: Option<String>,
    pub squashfs: Option<String>,
}

pub struct IsoArchive {
    file: File,
    pub format: String,
    pub volume_label: String,
    pub entries: Vec<IsoFileEntry>,
}

impl IsoArchive {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)
            .with_context(|| format!("Failed to open ISO image {}", path.display()))?;

        // Prefer UDF when present (Windows 10/11/Server ISOs store their real filesystem in UDF while ISO9660 only holds README.TXT)
        if let Ok((label, entries)) = parse_udf(&mut file) {
            if !entries.is_empty() {
                return Ok(Self {
                    file,
                    format: "UDF".to_string(),
                    volume_label: label,
                    entries,
                });
            }
        }

        let (format, label, entries) = parse_iso9660(&mut file)?;
        Ok(Self {
            file,
            format,
            volume_label: label,
            entries,
        })
    }

    pub fn inspect(&self, filename: &str) -> IsoInspectionResult {
        let mut boot = DetectedBootFiles::default();
        let mut total_size = 0u64;

        for e in &self.entries {
            if e.is_dir {
                continue;
            }
            total_size += e.size;
            let p = e.path.to_lowercase();
            // Windows detection
            if boot.boot_wim.is_none() && (p == "sources/boot.wim" || p.ends_with("/boot.wim")) {
                boot.boot_wim = Some(e.path.clone());
            }
            if boot.install_wim.is_none()
                && (p == "sources/install.wim"
                    || p == "sources/install.esd"
                    || p.ends_with("/install.wim")
                    || p.ends_with("/install.esd"))
            {
                boot.install_wim = Some(e.path.clone());
            }
            if boot.bcd.is_none() && (p == "boot/bcd" || p == "efi/microsoft/boot/bcd") {
                boot.bcd = Some(e.path.clone());
            }
            if boot.boot_sdi.is_none() && (p == "boot/boot.sdi" || p.ends_with("/boot.sdi")) {
                boot.boot_sdi = Some(e.path.clone());
            }
            // Linux detection
            if boot.kernel.is_none()
                && (p.ends_with("/vmlinuz")
                    || p.ends_with("/vmlinuz-lts")
                    || p.ends_with("/vmlinuz-virt")
                    || p.ends_with("/vmlinuz-linux")
                    || p.ends_with("/linux")
                    || p == "vmlinuz")
            {
                boot.kernel = Some(e.path.clone());
            }
            if boot.initrd.is_none()
                && (p.ends_with("/initrd")
                    || p.ends_with("/initrd.gz")
                    || p.ends_with("/initrd.img")
                    || p.ends_with("/initrd.lz")
                    || p.ends_with("/initramfs-lts")
                    || p.ends_with("/initramfs-virt")
                    || p.ends_with("/initramfs-linux.img")
                    || p == "initrd.img")
            {
                boot.initrd = Some(e.path.clone());
            }
            if boot.squashfs.is_none() && (p.ends_with(".squashfs") || p.ends_with(".sfs")) {
                boot.squashfs = Some(e.path.clone());
            }
        }

        let detected_os = if boot.boot_wim.is_some() {
            "windows".to_string()
        } else if let Some(k) = &boot.kernel {
            let kl = k.to_lowercase();
            if kl.contains("casper") {
                "ubuntu".to_string()
            } else if kl.contains("pxeboot") {
                "fedora".to_string()
            } else if kl.contains("arch/") {
                "arch".to_string()
            } else if kl.contains("vmlinuz-lts") || kl.contains("vmlinuz-virt") {
                "alpine".to_string()
            } else if kl.contains("install.amd") || kl.contains("live/") {
                "debian".to_string()
            } else {
                "linux_generic".to_string()
            }
        } else {
            "unknown".to_string()
        };

        let sample_files = self
            .entries
            .iter()
            .filter(|e| !e.is_dir)
            .take(50)
            .map(|e| e.path.clone())
            .collect();

        IsoInspectionResult {
            filename: filename.to_string(),
            format: self.format.clone(),
            volume_label: self.volume_label.clone(),
            detected_os,
            file_count: self.entries.iter().filter(|e| !e.is_dir).count(),
            total_size,
            detected_boot_files: boot,
            sample_files,
        }
    }

    /// Size in bytes of a file inside the image (case-insensitive path match).
    pub fn file_size(&self, iso_path: &str) -> Option<u64> {
        let target = iso_path.to_lowercase();
        self.entries
            .iter()
            .find(|e| !e.is_dir && e.path.to_lowercase() == target)
            .map(|e| e.size)
    }

    pub fn extract_file(&mut self, iso_path: &str, dest: &Path) -> Result<u64> {
        self.extract_file_with_progress(iso_path, dest, &NoProgress)
    }

    pub fn extract_file_with_progress(
        &mut self,
        iso_path: &str,
        dest: &Path,
        progress: &dyn ProgressSink,
    ) -> Result<u64> {
        let target = iso_path.to_lowercase();
        let entry = self
            .entries
            .iter()
            .find(|e| !e.is_dir && e.path.to_lowercase() == target)
            .cloned()
            .ok_or_else(|| anyhow!("File '{}' not found inside ISO", iso_path))?;

        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        progress.begin_item(&entry.path);
        let mut out = File::create(dest)?;
        let mut written = 0u64;
        let mut buf = vec![0u8; COPY_BUF_SIZE];

        match entry.locator {
            FileLocator::Inline(bytes) => {
                out.write_all(&bytes)?;
                written = bytes.len() as u64;
                progress.add_bytes(written);
            }
            FileLocator::SingleExtent { offset, length } => {
                written += copy_range(&mut self.file, &mut out, offset, length, &mut buf, progress)?;
            }
            FileLocator::MultiExtent(extents) => {
                let mut remaining = entry.size;
                for (offset, len) in extents {
                    let to_read = remaining.min(len);
                    if to_read == 0 {
                        break;
                    }
                    written += copy_range(&mut self.file, &mut out, offset, to_read, &mut buf, progress)?;
                    remaining -= to_read;
                }
            }
            FileLocator::Directory => return Err(anyhow!("Target '{}' is a directory", iso_path)),
        }
        out.flush()?;
        progress.finish_item();
        Ok(written)
    }

    pub fn extract_all(&mut self, dest_dir: &Path) -> Result<(usize, u64)> {
        self.extract_all_with_progress(dest_dir, &NoProgress)
    }

    pub fn extract_all_with_progress(
        &mut self,
        dest_dir: &Path,
        progress: &dyn ProgressSink,
    ) -> Result<(usize, u64)> {
        std::fs::create_dir_all(dest_dir)?;
        let files: Vec<IsoFileEntry> = self.entries.iter().filter(|e| !e.is_dir).cloned().collect();
        progress.set_total(files.iter().map(|f| f.size).sum(), files.len() as u64);
        let mut count = 0usize;
        let mut total = 0u64;
        for f in files {
            if progress.is_cancelled() {
                return Err(anyhow!("Extraction cancelled"));
            }
            let clean = f.path.trim_start_matches('/');
            let out_path = dest_dir.join(clean);
            total += self.extract_file_with_progress(&f.path, &out_path, progress)?;
            count += 1;
        }
        Ok((count, total))
    }
}

fn copy_range(
    src: &mut File,
    dst: &mut File,
    offset: u64,
    mut length: u64,
    buf: &mut [u8],
    progress: &dyn ProgressSink,
) -> Result<u64> {
    src.seek(SeekFrom::Start(offset))?;
    let mut total = 0u64;
    while length > 0 {
        if progress.is_cancelled() {
            return Err(anyhow!("Extraction cancelled"));
        }
        let want = (length as usize).min(buf.len());
        let n = src.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])?;
        total += n as u64;
        length -= n as u64;
        progress.add_bytes(n as u64);
    }
    Ok(total)
}

// ============================================================================
// ISO9660 + Joliet Reader
// ============================================================================

fn parse_iso9660(file: &mut File) -> Result<(String, String, Vec<IsoFileEntry>)> {
    let mut sector = [0u8; 2048];
    let mut pvd_root: Option<(u32, u32, String)> = None;
    let mut joliet_root: Option<(u32, u32, String)> = None;

    for lba in 16u64..48u64 {
        file.seek(SeekFrom::Start(lba * SECTOR_SIZE))?;
        if file.read_exact(&mut sector).is_err() {
            break;
        }
        if &sector[1..6] != b"CD001" {
            break;
        }
        let vd_type = sector[0];
        if vd_type == 255 {
            break;
        }
        let root_lba = u32::from_le_bytes([sector[158], sector[159], sector[160], sector[161]]);
        let root_len = u32::from_le_bytes([sector[166], sector[167], sector[168], sector[169]]);
        if vd_type == 1 {
            let label = String::from_utf8_lossy(&sector[40..72]).trim().to_string();
            pvd_root = Some((root_lba, root_len, label));
        } else if vd_type == 2 {
            // Check Joliet escape sequences (%/@, %/C, %/E) at offset 88..120
            let esc = &sector[88..120];
            if esc.windows(3).any(|w| w == b"%/@" || w == b"%/C" || w == b"%/E") {
                let label = decode_utf16be(&sector[40..72]).trim().to_string();
                joliet_root = Some((root_lba, root_len, label));
            }
        }
    }

    let (use_joliet, root_lba, root_len, label) = if let Some((l, s, lbl)) = joliet_root {
        (true, l, s, lbl)
    } else if let Some((l, s, lbl)) = pvd_root {
        (false, l, s, lbl)
    } else {
        return Err(anyhow!("Not a valid ISO9660 or UDF image"));
    };

    let mut entries = Vec::new();
    read_iso_dir(file, root_lba, root_len, "", use_joliet, &mut entries, 0)?;

    let fmt = if use_joliet {
        "ISO9660+Joliet".to_string()
    } else {
        "ISO9660".to_string()
    };
    Ok((fmt, label, entries))
}

fn read_iso_dir(
    file: &mut File,
    lba: u32,
    length: u32,
    prefix: &str,
    joliet: bool,
    out: &mut Vec<IsoFileEntry>,
    depth: usize,
) -> Result<()> {
    if depth > 24 || length == 0 || length > 16 * 1024 * 1024 {
        return Ok(());
    }
    let mut data = vec![0u8; length as usize];
    file.seek(SeekFrom::Start(lba as u64 * SECTOR_SIZE))?;
    file.read_exact(&mut data)?;

    let mut pos = 0usize;
    while pos < data.len() {
        let rec_len = data[pos] as usize;
        if rec_len == 0 {
            // Advance to next 2048-byte sector boundary
            pos = ((pos / 2048) + 1) * 2048;
            continue;
        }
        if pos + rec_len > data.len() || rec_len < 34 {
            break;
        }
        let rec = &data[pos..pos + rec_len];
        let ext_lba = u32::from_le_bytes([rec[2], rec[3], rec[4], rec[5]]);
        let ext_len = u32::from_le_bytes([rec[10], rec[11], rec[12], rec[13]]);
        let flags = rec[25];
        let name_len = rec[32] as usize;
        if 33 + name_len <= rec.len() {
            let name_bytes = &rec[33..33 + name_len];
            // Skip '.' (0x00) and '..' (0x01)
            if !(name_len == 1 && (name_bytes[0] == 0 || name_bytes[0] == 1)) {
                let raw_name = if joliet {
                    decode_utf16be(name_bytes)
                } else {
                    String::from_utf8_lossy(name_bytes).into_owned()
                };
                // Strip ISO9660 version suffix `;1` and trailing dot
                let clean_name = raw_name
                    .split(';')
                    .next()
                    .unwrap_or(&raw_name)
                    .trim_end_matches('.')
                    .to_string();
                if !clean_name.is_empty() {
                    let full_path = if prefix.is_empty() {
                        clean_name
                    } else {
                        format!("{}/{}", prefix, clean_name)
                    };
                    let is_dir = (flags & 0x02) != 0;
                    if is_dir {
                        out.push(IsoFileEntry {
                            path: full_path.clone(),
                            size: 0,
                            is_dir: true,
                            locator: FileLocator::Directory,
                        });
                        let _ = read_iso_dir(file, ext_lba, ext_len, &full_path, joliet, out, depth + 1);
                    } else {
                        out.push(IsoFileEntry {
                            path: full_path,
                            size: ext_len as u64,
                            is_dir: false,
                            locator: FileLocator::SingleExtent {
                                offset: ext_lba as u64 * SECTOR_SIZE,
                                length: ext_len as u64,
                            },
                        });
                    }
                }
            }
        }
        pos += rec_len;
    }
    Ok(())
}

// ============================================================================
// Pure-Rust UDF (ECMA-167 / ISO 13346) Reader for Windows 10/11/Server ISOs
// ============================================================================

fn parse_udf(file: &mut File) -> Result<(String, Vec<IsoFileEntry>)> {
    // 1. Read Anchor Volume Descriptor Pointer (AVDP) at sector 256
    let mut sector = [0u8; 2048];
    file.seek(SeekFrom::Start(256 * SECTOR_SIZE))?;
    file.read_exact(&mut sector)?;
    let tag_id = u16::from_le_bytes([sector[0], sector[1]]);
    if tag_id != 2 {
        return Err(anyhow!("No UDF AVDP at sector 256"));
    }
    let main_vds_len = u32::from_le_bytes([sector[16], sector[17], sector[18], sector[19]]);
    let main_vds_loc = u32::from_le_bytes([sector[20], sector[21], sector[22], sector[23]]);

    // 2. Scan Main Volume Descriptor Sequence for Partition Descriptor (tag 5) & Logical Volume Descriptor (tag 6)
    let vds_sectors = (main_vds_len as u64 + SECTOR_SIZE - 1) / SECTOR_SIZE;
    let mut part_start_lba: Option<u32> = None;
    let mut fsd_loc: Option<u32> = None;
    let mut fsd_len: Option<u32> = None;
    let mut vol_label = String::from("UDF_VOLUME");

    for i in 0..vds_sectors.min(64) {
        file.seek(SeekFrom::Start((main_vds_loc as u64 + i) * SECTOR_SIZE))?;
        if file.read_exact(&mut sector).is_err() {
            break;
        }
        let tid = u16::from_le_bytes([sector[0], sector[1]]);
        if tid == 8 {
            break; // Terminating Descriptor
        } else if tid == 5 {
            // Partition Descriptor: Partition Starting Location at offset 188
            part_start_lba = Some(u32::from_le_bytes([sector[188], sector[189], sector[190], sector[191]]));
        } else if tid == 6 {
            // Logical Volume Descriptor: Logical Volume Identifier (dstring 128B at offset 84)
            vol_label = decode_udf_dstring(&sector[84..212]);
            // Logical Volume Contents Use (Long AD, 16 bytes at offset 248): len(4), loc(4), part_ref(2)
            fsd_len = Some(u32::from_le_bytes([sector[248], sector[249], sector[250], sector[251]]) & 0x3FFF_FFFF);
            fsd_loc = Some(u32::from_le_bytes([sector[252], sector[253], sector[254], sector[255]]));
        }
    }

    let part_start = part_start_lba.ok_or_else(|| anyhow!("UDF Partition Descriptor missing"))?;
    let fsd_lba = fsd_loc.ok_or_else(|| anyhow!("UDF File Set Descriptor location missing"))?;
    let _ = fsd_len;

    // 3. Read File Set Descriptor (tag 256)
    file.seek(SeekFrom::Start((part_start as u64 + fsd_lba as u64) * SECTOR_SIZE))?;
    file.read_exact(&mut sector)?;
    let fsd_tag = u16::from_le_bytes([sector[0], sector[1]]);
    if fsd_tag != 256 {
        return Err(anyhow!("Invalid UDF FSD tag {}", fsd_tag));
    }
    // Root Directory ICB (Long AD at offset 400): len(4), lba(4), part(2)
    let root_icb_lba = u32::from_le_bytes([sector[404], sector[405], sector[406], sector[407]]);

    let mut entries = Vec::new();
    read_udf_dir(file, part_start, root_icb_lba, "", &mut entries, 0)?;
    Ok((vol_label, entries))
}

fn parse_udf_fe(file: &mut File, part_start: u32, icb_lba: u32) -> Result<(u8, u64, FileLocator)> {
    let mut sector = [0u8; 2048];
    file.seek(SeekFrom::Start((part_start as u64 + icb_lba as u64) * SECTOR_SIZE))?;
    file.read_exact(&mut sector)?;

    let tag_id = u16::from_le_bytes([sector[0], sector[1]]);
    if tag_id != 261 && tag_id != 266 {
        return Err(anyhow!("Unexpected UDF File Entry tag {}", tag_id));
    }
    // ICB Tag starts at offset 16: File Type is at offset 16 + 11 = 27; Flags at offset 16 + 18 = 34
    let file_type = sector[27];
    let icb_flags = u16::from_le_bytes([sector[34], sector[35]]);
    let ad_type = icb_flags & 0x07;

    let info_len = u64::from_le_bytes([
        sector[56], sector[57], sector[58], sector[59], sector[60], sector[61], sector[62], sector[63],
    ]);

    let (ea_len, ad_len, ad_base) = if tag_id == 261 {
        let l_ea = u32::from_le_bytes([sector[168], sector[169], sector[170], sector[171]]) as usize;
        let l_ad = u32::from_le_bytes([sector[172], sector[173], sector[174], sector[175]]) as usize;
        (l_ea, l_ad, 176usize)
    } else {
        // Extended File Entry (tag 266)
        let l_ea = u32::from_le_bytes([sector[208], sector[209], sector[210], sector[211]]) as usize;
        let l_ad = u32::from_le_bytes([sector[212], sector[213], sector[214], sector[215]]) as usize;
        (l_ea, l_ad, 216usize)
    };

    let ad_start = ad_base + ea_len;
    let ad_end = (ad_start + ad_len).min(sector.len());
    let ad_bytes = &sector[ad_start..ad_end];

    let locator = match ad_type {
        3 => {
            // Inline embedded data inside File Entry
            let take_len = (info_len as usize).min(ad_bytes.len());
            FileLocator::Inline(ad_bytes[..take_len].to_vec())
        }
        0 => {
            // Short Allocation Descriptors (8 bytes each: length u32, position u32)
            let mut extents = Vec::new();
            for chunk in ad_bytes.chunks_exact(8) {
                let raw_len = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                let ext_type = raw_len >> 30;
                let len = (raw_len & 0x3FFF_FFFF) as u64;
                let pos = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                if len == 0 {
                    continue;
                }
                if ext_type == 0 {
                    extents.push(((part_start as u64 + pos as u64) * SECTOR_SIZE, len));
                }
            }
            if extents.len() == 1 {
                FileLocator::SingleExtent {
                    offset: extents[0].0,
                    length: info_len.min(extents[0].1),
                }
            } else {
                FileLocator::MultiExtent(extents)
            }
        }
        1 => {
            // Long Allocation Descriptors (16 bytes each: length u32, lba u32, part u16, impl 6B)
            let mut extents = Vec::new();
            for chunk in ad_bytes.chunks_exact(16) {
                let raw_len = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                let ext_type = raw_len >> 30;
                let len = (raw_len & 0x3FFF_FFFF) as u64;
                let pos = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                if len == 0 {
                    continue;
                }
                if ext_type == 0 {
                    extents.push(((part_start as u64 + pos as u64) * SECTOR_SIZE, len));
                }
            }
            if extents.len() == 1 {
                FileLocator::SingleExtent {
                    offset: extents[0].0,
                    length: info_len.min(extents[0].1),
                }
            } else {
                FileLocator::MultiExtent(extents)
            }
        }
        _ => FileLocator::MultiExtent(Vec::new()),
    };

    Ok((file_type, info_len, locator))
}

fn read_locator_bytes(file: &mut File, size: u64, locator: &FileLocator) -> Result<Vec<u8>> {
    let cap = (size as usize).min(16 * 1024 * 1024);
    match locator {
        FileLocator::Inline(v) => Ok(v.clone()),
        FileLocator::SingleExtent { offset, length } => {
            let take = (cap as u64).min(*length) as usize;
            let mut buf = vec![0u8; take];
            file.seek(SeekFrom::Start(*offset))?;
            file.read_exact(&mut buf)?;
            Ok(buf)
        }
        FileLocator::MultiExtent(extents) => {
            let mut out = Vec::with_capacity(cap);
            let mut rem = cap as u64;
            for &(offset, len) in extents {
                if rem == 0 {
                    break;
                }
                let take = rem.min(len) as usize;
                let mut tmp = vec![0u8; take];
                file.seek(SeekFrom::Start(offset))?;
                file.read_exact(&mut tmp)?;
                out.extend_from_slice(&tmp);
                rem -= take as u64;
            }
            Ok(out)
        }
        FileLocator::Directory => Ok(Vec::new()),
    }
}

fn read_udf_dir(
    file: &mut File,
    part_start: u32,
    dir_icb_lba: u32,
    prefix: &str,
    out: &mut Vec<IsoFileEntry>,
    depth: usize,
) -> Result<()> {
    if depth > 24 {
        return Ok(());
    }
    let (_ftype, size, loc) = parse_udf_fe(file, part_start, dir_icb_lba)?;
    let data = read_locator_bytes(file, size, &loc)?;

    let mut pos = 0usize;
    while pos + 38 <= data.len() {
        let tid = u16::from_le_bytes([data[pos], data[pos + 1]]);
        if tid != 257 {
            break;
        }
        let chars = data[pos + 18]; // File Characteristics: bit 1 = dir, bit 2 = deleted, bit 3 = parent
        let l_fi = data[pos + 19] as usize;
        let child_icb_lba = u32::from_le_bytes([data[pos + 24], data[pos + 25], data[pos + 26], data[pos + 27]]);
        let l_iu = u16::from_le_bytes([data[pos + 36], data[pos + 37]]) as usize;

        let name_start = pos + 38 + l_iu;
        let name_end = name_start + l_fi;
        if name_end > data.len() {
            break;
        }
        let fid_len = ((38 + l_iu + l_fi + 3) / 4) * 4;

        let is_deleted = (chars & 0x04) != 0;
        let is_parent = (chars & 0x08) != 0;
        let is_dir = (chars & 0x02) != 0;

        if !is_deleted && !is_parent && l_fi > 0 {
            let name = decode_udf_ostr(&data[name_start..name_end]);
            if !name.is_empty() {
                let full_path = if prefix.is_empty() {
                    name
                } else {
                    format!("{}/{}", prefix, name)
                };
                if is_dir {
                    out.push(IsoFileEntry {
                        path: full_path.clone(),
                        size: 0,
                        is_dir: true,
                        locator: FileLocator::Directory,
                    });
                    let _ = read_udf_dir(file, part_start, child_icb_lba, &full_path, out, depth + 1);
                } else if let Ok((_, fsize, floc)) = parse_udf_fe(file, part_start, child_icb_lba) {
                    out.push(IsoFileEntry {
                        path: full_path,
                        size: fsize,
                        is_dir: false,
                        locator: floc,
                    });
                }
            }
        }
        pos += fid_len.max(4);
    }
    Ok(())
}

fn decode_udf_dstring(raw: &[u8]) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let len = raw[raw.len() - 1] as usize;
    if len == 0 || len >= raw.len() {
        return String::new();
    }
    decode_udf_ostr(&raw[..len])
}

fn decode_udf_ostr(raw: &[u8]) -> String {
    if raw.is_empty() {
        return String::new();
    }
    match raw[0] {
        8 => String::from_utf8_lossy(&raw[1..]).trim_matches('\0').to_string(),
        16 => decode_utf16be(&raw[1..]).trim_matches('\0').to_string(),
        _ => String::from_utf8_lossy(raw).trim_matches('\0').to_string(),
    }
}

fn decode_utf16be(raw: &[u8]) -> String {
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}
