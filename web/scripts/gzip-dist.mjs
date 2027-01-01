// Pre-compress dist assets (SPEC §4.2 gzip precompression). The Rust
// server serves the .gz sibling when the client accepts gzip.
import { readdirSync, readFileSync, writeFileSync, statSync } from 'node:fs';
import { join, extname } from 'node:path';
import { gzipSync } from 'node:zlib';
const dist = new URL('../dist', import.meta.url).pathname;
let total = 0, gzTotal = 0;
function walk(dir) {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) walk(p);
    else if (['.js', '.css', '.html', '.svg', '.json'].includes(extname(p))) {
      const raw = readFileSync(p);
      const gz = gzipSync(raw, { level: 9 });
      writeFileSync(p + '.gz', gz);
      total += raw.length; gzTotal += gz.length;
    }
  }
}
walk(dist);
console.log(`dist gzip: ${gzTotal} bytes (raw ${total})`);
if (gzTotal > 400 * 1024) { console.error('frontend gzip budget exceeded: >400KB (SPEC §4.2)'); process.exit(1); }
