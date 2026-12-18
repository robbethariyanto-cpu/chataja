# Panduan Setup VPS, Backup, Restore & Deploy Pages (Fase 1)

## 1. Prasyarat VPS
- VPS Linux (Ubuntu 22.04/24.04 atau Debian 12), minimal 2 vCPU / 2 GB RAM / 25 GB SSD.
- Docker Engine + Docker Compose v2, `python3`, `curl`, `openssl`, `cron`.
- DNS:
  - Record `A`/`AAAA` `matrix.example.com` -> IP publik VPS.
  - (Opsional federasi jika `MATRIX_SERVER_NAME=example.com`) arahkan apex `example.com` ke VPS atau host `/.well-known/matrix/*` di domain utama.
- Firewall (UFW): buka hanya port `22` (SSH), `80` (HTTP), dan `443` (TCP & UDP untuk HTTPS/HTTP3). **Jangan buka port `5432` atau `8008`.**

## 2. Inisialisasi & Menjalankan Backend

```bash
cp infra/.env.example infra/.env
# Edit infra/.env: isi MATRIX_SERVER_NAME, MATRIX_DOMAIN, FRONTEND_ORIGIN,
# POSTGRES_PASSWORD (unik & kuat), dan sesuaikan BACKUP_DIR.
nano infra/.env

chmod +x infra/scripts/*.sh
./infra/scripts/init-synapse.sh

cd infra
docker compose up -d
docker compose ps
```

Pastikan semua layanan berstatus `healthy`:
- `curl -fsS https://matrix.example.com/health` -> `OK`
- `curl -fsS https://matrix.example.com/.well-known/matrix/client`
- `curl -fsS https://matrix.example.com/.well-known/matrix/server`

### Membuat Akun Pengguna Pertama (Registrasi Publik Dinonaktifkan)
```bash
docker compose -f infra/docker-compose.yml exec synapse \
  register_new_matrix_user -c /data/homeserver.yaml http://localhost:8008
```

## 3. Jadwal Backup PostgreSQL Harian (7 Harian + 4 Mingguan)

Uji skrip backup secara manual terlebih dahulu:
```bash
sudo mkdir -p /var/backups/matrix-archive-chat
./infra/scripts/backup-pg.sh
```

Tambahkan ke crontab (`crontab -e`) untuk berjalan setiap hari pukul 03:15 UTC:
```cron
15 3 * * * /ABSOLUTE/PATH/TO/REPO/infra/scripts/backup-pg.sh >> /var/log/matrix-backup.log 2>&1
```

File yang dicadangkan:
- `daily/synapse_<timestamp>.dump` + `.sha256` (disimpan **7** terbaru)
- `weekly/synapse_weekly_<timestamp>.dump` + `.sha256` (disimpan **4** terbaru, dipromosikan tiap Minggu)
- `keys/<server_name>.signing.key`

> **Penting:** Skrip ini mencadangkan database PostgreSQL & signing key. Cadangkan direktori `infra/synapse-data/media_store` secara berkala dengan `rsync`/`restic` ke penyimpanan eksternal.

## 4. Prosedur Restore PostgreSQL

```bash
# Lihat daftar dump yang tersedia
ls -lh /var/backups/matrix-archive-chat/daily/
ls -lh /var/backups/matrix-archive-chat/weekly/

# Jalankan restore (memverifikasi SHA-256, menghentikan Synapse,
# membuat ulang DB dengan UTF8/C collation, memulihkan dump, lalu cek /health)
./infra/scripts/restore-pg.sh /var/backups/matrix-archive-chat/daily/synapse_YYYYMMDDTHHMMSSZ.dump
```

Jika migrasi ke VPS baru, salin juga `keys/<server_name>.signing.key` dan `media_store` ke `infra/synapse-data/` sebelum menjalankan `docker compose up -d`.

## 5. Build & Deploy Frontend ke Cloudflare Pages

*(Akan terpakai penuh setelah Chunk 1B & 1C selesai)*

Prasyarat lokal/CI:
- Rust toolchain + target `wasm32-unknown-unknown` (`rustup target add wasm32-unknown-unknown`)
- `trunk` (`cargo install trunk`)
- `wasm-bindgen-cli` **harus sama persis dengan versi crate `wasm-bindgen` di `Cargo.toml`/`Cargo.lock`** (saat ini `0.2.100`) untuk mencegah panic `"wasm-bindgen version mismatch"`:
  ```bash
  cargo install wasm-bindgen-cli --version 0.2.100 --locked
  ```
- `wasm-opt` (paket `binaryen`)
- `wrangler` (`npm i -g wrangler` lalu `wrangler login`)

Build saja (untuk cek ukuran bundle):
```bash
./infra/scripts/deploy-pages.sh --build-only
```

Deploy ke Cloudflare Pages:
```bash
./infra/scripts/deploy-pages.sh
```
