# Arsitektur Sistem — Matrix Archive Chat (Fase 1)

Dokumen ini mencatat keputusan arsitektur, alur data, keamanan, dan batasan teknis untuk **Fase 1** (chat inti Matrix + impor riwayat WhatsApp & Telegram).

## 1. Keputusan Arsitektur Terkunci

| Komponen | Keputusan Fase 1 | Alasan |
| --- | --- | --- |
| Frontend | **Leptos CSR** (Rust -> WASM, build Trunk) | Reaktivitas granular ringan, ukuran bundle kecil, deploy statis ke Cloudflare Pages |
| Klien Matrix & E2EE | **`matrix-sdk` penuh** (`opt-level = "z"`, `lto = true`, `wasm-opt`, lazy chunks) | E2EE standar Matrix (Olm/Megolm via vodozemac) tanpa enkripsi buatan sendiri; modul berat (crypto/parser/media viewer) di-lazy-load agar UI awal <2 MB |
| Homeserver | **Matrix Synapse** self-hosted + **PostgreSQL 16** (Docker Compose di VPS) | Stabil, dukungan penuh E2EE & multi-device sync, kontrol penuh data |
| Reverse Proxy | **Caddy 2** | TLS Let's Encrypt otomatis, konfigurasi ringkas, melayani `/.well-known/matrix/*` |
| Penyimpanan Media | **Media repo lokal Synapse** (disk VPS) | Sederhana, nol dependensi plugin; migrasi ke Cloudflare R2 (S3 provider) ditunda ke Fase 2 |
| Job Impor Arsip | **Web Worker WASM** (client-side) | Klien sudah memegang room key E2EE, tidak perlu menambah sidecar sebagai member room; hemat RAM VPS |
| Backup Database | `pg_dump` custom format harian + retensi **7 harian & 4 mingguan** | Pemulihan cepat + checksum SHA-256 + backup signing key Synapse |

## 2. Diagram Komponen

```text
Browser Pengguna (Cloudflare Pages: Leptos CSR WASM)
 ├── Initial UI Bundle (<2 MB target)
 ├── Lazy Chunks: E2EE/Crypto (matrix-sdk), Archive Parser Worker, Media Viewer
 ├── IndexedDB: Cryptostore Matrix + Checkpoint Progres Impor (resume setelah refresh)
 └── HTTPS / Fetch
       │
       ▼
Caddy 2 (VPS — ports 80/443, TLS otomatis)
 ├── /.well-known/matrix/server   -> JSON discovery federasi opsional
 ├── /.well-known/matrix/client   -> JSON discovery homeserver
 ├── /_synapse/admin/*            -> 403 Forbidden (akses hanya via SSH loopback)
 └── /_matrix/* & /_synapse/client/*
       │
       ▼
Matrix Synapse (proxy_net + backend_net)
 ├── E2EE default untuk room privat (encryption_enabled_by_default_for_room_type: invite)
 ├── Rate limit aktif & registrasi dibatasi
 └── Media store lokal (/data/media_store, maks 100 MB/file)
       │
       ▼
PostgreSQL 16 (backend_net internal — tidak diekspos ke publik)
```

## 3. Pengurutan Pesan di Room `imported` (`original_ts` vs `origin_server_ts`)

**Penting:** Pesan hasil impor di dalam room bertanda `imported` **diurutkan berdasarkan metadata `original_ts`** yang disimpan di payload event — **bukan** berdasarkan `origin_server_ts` milik server Synapse.

Alasan teknis:
1. Matrix Client-Server API standar **tidak mengizinkan klien memalsukan `origin_server_ts`**. Setiap event yang dikirim klien selalu diberi timestamp waktu server menerima event tersebut.
2. Mengubah `origin_server_ts` membutuhkan mekanisme khusus (Application Service *timestamp massaging* atau manipulasi database langsung) yang menambah permukaan serangan, merusak kesederhanaan E2EE standar, dan tidak sesuai dengan prinsip Fase 1 (murni CS API tanpa sidecar server).
3. Oleh karena itu, setiap event hasil impor menyertakan blok metadata custom (contoh: `id.app.imported`):
   - `imported`: `true`
   - `source`: `"whatsapp"` atau `"telegram"`
   - `original_ts`: epoch milidetik UTC dari file arsip asli
   - `original_sender`: nama pengirim asli di WhatsApp/Telegram
   - `read_only`: `true`
4. Frontend mengenali state event `imported: true` pada room tersebut, menonaktifkan composer pesan (mode *read-only*), dan mengurutkan timeline secara deterministik berdasarkan `(original_ts, sequence_index)`.

## 4. Kontrak UX & Keandalan Impor Web Worker (Client-Side)

Karena parsing dan unggah berjalan di **Web Worker WASM** di browser pada Fase 1:
- **Peringatan eksplisit wajib tampil** selama proses berjalan: *"Jangan tutup tab browser saat impor sedang berjalan."*
- **Checkpoint di IndexedDB:** Setiap batch event/media yang sukses diunggah menyimpan indeks terakhir dan `room_id` tujuan di IndexedDB, sehingga pengguna dapat melakukan *resume* jika tab tidak sengaja di-refresh.
- **Batas ukuran file:** Maksimal **100 MB** per file arsip/media dengan pesan validasi yang jelas dan sanitasi nama file (pencegahan *path traversal* dari entri ZIP).
- **Fase 2 (catatan evolusi):** Jika di masa depan dibutuhkan impor bulk besar atau broadcast yang tetap berjalan saat pengguna offline, proses impor dapat dipindahkan ke sidecar Rust/Axum di VPS.

## 5. Postur Keamanan & Batasan Fase 1

- **Secrets:** Semua kredensial berada di `infra/.env` (tidak di-commit). `homeserver.yaml` di-render oleh `infra/scripts/init-synapse.sh` dengan `umask 077`.
- **Admin API:** `/_synapse/admin/*` diblokir oleh Caddy (`403`), dan port `8008` tidak dipublikasikan ke host (hanya diakses internal oleh Caddy lewat `proxy_net` atau via `docker compose exec synapse`).
- **Registrasi & Rate Limit:** `enable_registration: false` secara default (akun dibuat via CLI admin), dilengkapi rate limit wajar pada login, pesan, join, registrasi, dan upload media.
- **Enkripsi:** Tidak ada kriptografi kustom; seluruh E2EE & verifikasi perangkat dikelola oleh standar Matrix (`matrix-sdk` + Synapse).
