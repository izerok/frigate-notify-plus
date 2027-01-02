// Minimal QR encoder for the HomeKit setup URI (X-HM://…, always
// 20 chars): byte mode, error-correction level M, versions 1–3,
// fixed mask 0 (any mask is valid — scanners read it from the
// format bits). Written in-tree so the console needs no QR
// dependency; returns null for payloads that do not fit, and the
// page falls back to the big setup code + copyable URI.
//
// Verified by an independent decoder check (format bits, unmask,
// zigzag readback, Reed–Solomon syndrome, payload equality) —
// see m4-rust/INTEGRATION-REPORT.md.

const TOTAL_CODEWORDS = [26, 44, 70];
const EC_PER_BLOCK = [10, 16, 26]; // level M, versions 1-3 (1 block each)
const REMAINDER_BITS = [0, 7, 7];
const ALIGNMENT = [[], [6, 18], [6, 22]];

// GF(256) with primitive polynomial 0x11d, generator 2.
const EXP = new Array<number>(512);
const LOG = new Array<number>(256);
{
  let x = 1;
  for (let i = 0; i < 255; i++) {
    EXP[i] = x;
    LOG[x] = i;
    x <<= 1;
    if (x & 0x100) x ^= 0x11d;
  }
  for (let i = 255; i < 512; i++) EXP[i] = EXP[i - 255];
}
const gfMul = (a: number, b: number) =>
  a === 0 || b === 0 ? 0 : EXP[LOG[a] + LOG[b]];

function rsDivisor(degree: number): number[] {
  const result = new Array<number>(degree).fill(0);
  result[degree - 1] = 1;
  let root = 1;
  for (let i = 0; i < degree; i++) {
    for (let j = 0; j < result.length; j++) {
      result[j] = gfMul(result[j], root);
      if (j + 1 < result.length) result[j] ^= result[j + 1];
    }
    root = gfMul(root, 2);
  }
  return result;
}

function rsRemainder(data: number[], divisor: number[]): number[] {
  const result = new Array<number>(divisor.length).fill(0);
  for (const b of data) {
    const factor = b ^ result.shift()!;
    result.push(0);
    divisor.forEach((coef, i) => {
      result[i] ^= gfMul(coef, factor);
    });
  }
  return result;
}

/** Encode `text` as a QR module matrix (true = dark), or null. */
export function qrMatrix(text: string): boolean[][] | null {
  const bytes = [...new TextEncoder().encode(text)];
  let version = 0;
  let dataCodewords: number[] = [];
  for (let v = 1; v <= 3; v++) {
    const dataCapacity = TOTAL_CODEWORDS[v - 1] - EC_PER_BLOCK[v - 1];
    // 4 mode bits + 8 length bits + payload must fit.
    if (4 + 8 + bytes.length * 8 > dataCapacity * 8) continue;
    version = v;
    const bits: number[] = [];
    const push = (value: number, length: number) => {
      for (let i = length - 1; i >= 0; i--) bits.push((value >>> i) & 1);
    };
    push(0b0100, 4);
    push(bytes.length, 8);
    for (const b of bytes) push(b, 8);
    push(0, Math.min(4, dataCapacity * 8 - bits.length));
    while (bits.length % 8 !== 0) bits.push(0);
    for (let pad = 0xec; bits.length < dataCapacity * 8; pad ^= 0xec ^ 0x11) {
      push(pad, 8);
    }
    dataCodewords = [];
    for (let i = 0; i < bits.length; i += 8) {
      dataCodewords.push(bits.slice(i, i + 8).reduce((a, b) => (a << 1) | b, 0));
    }
    break;
  }
  if (!version) return null;

  const ec = rsRemainder(dataCodewords, rsDivisor(EC_PER_BLOCK[version - 1]));
  const codewords = [...dataCodewords, ...ec];

  const size = version * 4 + 17;
  const modules: (boolean | null)[][] = Array.from({ length: size }, () =>
    new Array<boolean | null>(size).fill(null));
  const set = (x: number, y: number, dark: boolean) => {
    if (0 <= x && x < size && 0 <= y && y < size) modules[y][x] = dark;
  };
  // Timing patterns.
  for (let i = 0; i < size; i++) {
    set(i, 6, i % 2 === 0);
    set(6, i, i % 2 === 0);
  }
  // Finder patterns with separators.
  const finder = (cx: number, cy: number) => {
    for (let dy = -4; dy <= 4; dy++) {
      for (let dx = -4; dx <= 4; dx++) {
        const dist = Math.max(Math.abs(dx), Math.abs(dy));
        set(cx + dx, cy + dy, dist !== 2 && dist !== 4);
      }
    }
  };
  finder(3, 3);
  finder(size - 4, 3);
  finder(3, size - 4);
  // Alignment patterns (skip the three finder corners).
  const centers = ALIGNMENT[version - 1];
  for (const cy of centers) {
    for (const cx of centers) {
      if ((cx === centers[0] && cy === centers[0])
        || (cx === centers[0] && cy === centers[centers.length - 1])
        || (cx === centers[centers.length - 1] && cy === centers[0])) continue;
      for (let dy = -2; dy <= 2; dy++) {
        for (let dx = -2; dx <= 2; dx++) {
          set(cx + dx, cy + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1);
        }
      }
    }
  }
  // Reserve format bits (filled after data placement) + dark module.
  const reserveFormat = () => {
    for (let i = 0; i < 6; i++) set(8, i, false);
    set(8, 7, false); set(8, 8, false); set(7, 8, false);
    for (let i = 9; i < 15; i++) set(14 - i, 8, false);
    for (let i = 0; i < 8; i++) set(size - 1 - i, 8, false);
    for (let i = 8; i < 15; i++) set(8, size - 15 + i, false);
    set(8, size - 8, true); // dark module
  };
  reserveFormat();

  // Data placement: zigzag from bottom-right, skipping column 6.
  const dataBits: number[] = [];
  for (const cw of codewords) {
    for (let i = 7; i >= 0; i--) dataBits.push((cw >>> i) & 1);
  }
  for (let i = 0; i < REMAINDER_BITS[version - 1]; i++) dataBits.push(0);
  let bitIndex = 0;
  for (let right = size - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5;
    for (let vert = 0; vert < size; vert++) {
      for (let j = 0; j < 2; j++) {
        const x = right - j;
        const upward = ((right + 1) & 2) === 0;
        const y = upward ? size - 1 - vert : vert;
        if (modules[y][x] === null) {
          let dark = bitIndex < dataBits.length && dataBits[bitIndex++] === 1;
          if ((x + y) % 2 === 0) dark = !dark; // mask 0
          modules[y][x] = dark;
        }
      }
    }
  }

  // Format bits: EC level M = 00, mask 0 → data 00000, BCH(15,5).
  const formatData = 0b00000;
  let rem = formatData;
  for (let i = 0; i < 10; i++) rem = (rem << 1) ^ ((rem >>> 9) * 0x537);
  const formatBits = ((formatData << 10) | rem) ^ 0x5412;
  const bit = (i: number) => ((formatBits >>> i) & 1) !== 0;
  for (let i = 0; i <= 5; i++) set(8, i, bit(i));
  set(8, 7, bit(6));
  set(8, 8, bit(7));
  set(7, 8, bit(8));
  for (let i = 9; i < 15; i++) set(14 - i, 8, bit(i));
  for (let i = 0; i < 8; i++) set(size - 1 - i, 8, bit(i));
  for (let i = 8; i < 15; i++) set(8, size - 15 + i, bit(i));
  set(8, size - 8, true);

  return modules.map((row) => row.map((m) => m === true));
}

/** SVG path for the dark modules of `text`'s QR code, with a
 * 4-module quiet zone baked into the viewBox coordinates. */
export function qrSvgPath(text: string): { path: string; size: number } | null {
  const matrix = qrMatrix(text);
  if (!matrix) return null;
  let path = '';
  matrix.forEach((row, y) => {
    row.forEach((dark, x) => {
      if (dark) path += `M${x + 4} ${y + 4}h1v1h-1z`;
    });
  });
  return { path, size: matrix.length + 8 };
}
