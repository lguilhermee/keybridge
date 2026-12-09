// Minimal ISO/IEC 18004 QR Code encoder (byte mode, EC level M, versions 1-14).
// Zero external dependencies; renders a boolean matrix suitable for crisp SVG output.

export interface QrMatrix {
  size: number;
  modules: boolean[][];
}

// Total codewords, EC codewords per block, and block groups for Error Correction Level M (versions 1..14).
// Byte-mode capacity at version 14-M is 362 bytes, well above any LAN/Tailscale pairing URL.
const VERSION_INFO: ReadonlyArray<{
  totalCodewords: number;
  ecPerBlock: number;
  blocks: ReadonlyArray<[count: number, dataCodewords: number]>;
}> = [
  // v1 (21x21)
  { totalCodewords: 26, ecPerBlock: 10, blocks: [[1, 16]] },
  // v2 (25x25)
  { totalCodewords: 44, ecPerBlock: 16, blocks: [[1, 28]] },
  // v3 (29x29)
  { totalCodewords: 70, ecPerBlock: 26, blocks: [[1, 44]] },
  // v4 (33x33)
  { totalCodewords: 100, ecPerBlock: 18, blocks: [[2, 32]] },
  // v5 (37x37)
  { totalCodewords: 134, ecPerBlock: 24, blocks: [[2, 43]] },
  // v6 (41x41)
  { totalCodewords: 172, ecPerBlock: 16, blocks: [[4, 27]] },
  // v7 (45x45)
  { totalCodewords: 196, ecPerBlock: 18, blocks: [[4, 31]] },
  // v8 (49x49)
  { totalCodewords: 242, ecPerBlock: 22, blocks: [[2, 38], [2, 39]] },
  // v9 (53x53)
  { totalCodewords: 292, ecPerBlock: 22, blocks: [[3, 36], [2, 37]] },
  // v10 (57x57)
  { totalCodewords: 346, ecPerBlock: 26, blocks: [[4, 43], [1, 44]] },
  // v11 (61x61)
  { totalCodewords: 404, ecPerBlock: 30, blocks: [[1, 50], [4, 51]] },
  // v12 (65x65)
  { totalCodewords: 466, ecPerBlock: 22, blocks: [[6, 36], [2, 37]] },
  // v13 (69x69)
  { totalCodewords: 532, ecPerBlock: 22, blocks: [[8, 37], [1, 38]] },
  // v14 (73x73)
  { totalCodewords: 581, ecPerBlock: 24, blocks: [[4, 40], [5, 41]] },
];

const ALIGNMENT_PATTERNS: ReadonlyArray<ReadonlyArray<number>> = [
  [],
  [6, 18],
  [6, 22],
  [6, 26],
  [6, 30],
  [6, 34],
  [6, 22, 38],
  [6, 24, 42],
  [6, 26, 46],
  [6, 28, 50],
  [6, 30, 54],
  [6, 32, 58],
  [6, 34, 62],
  [6, 26, 46, 66],
];

// GF(256) with primitive polynomial 0x11d (x^8 + x^4 + x^3 + x^2 + 1)
const GF_EXP = new Uint8Array(512);
const GF_LOG = new Uint8Array(256);
(() => {
  let value = 1;
  for (let index = 0; index < 255; index += 1) {
    GF_EXP[index] = value;
    GF_LOG[value] = index;
    value <<= 1;
    if (value & 0x100) value ^= 0x11d;
  }
  for (let index = 255; index < 512; index += 1) {
    GF_EXP[index] = GF_EXP[index - 255];
  }
})();

function gfMul(a: number, b: number): number {
  if (a === 0 || b === 0) return 0;
  return GF_EXP[GF_LOG[a] + GF_LOG[b]];
}

function rsGeneratorPoly(degree: number): Uint8Array {
  let poly = new Uint8Array([1]);
  for (let index = 0; index < degree; index += 1) {
    const next = new Uint8Array(poly.length + 1);
    const factor = GF_EXP[index];
    for (let j = 0; j < poly.length; j += 1) {
      next[j] ^= poly[j];
      next[j + 1] ^= gfMul(poly[j], factor);
    }
    poly = next;
  }
  return poly;
}

function rsRemainder(data: Uint8Array, ecLength: number): Uint8Array {
  const generator = rsGeneratorPoly(ecLength);
  const result = new Uint8Array(ecLength);
  for (let i = 0; i < data.length; i += 1) {
    const factor = data[i] ^ result[0];
    result.copyWithin(0, 1);
    result[ecLength - 1] = 0;
    if (factor !== 0) {
      for (let j = 0; j < ecLength; j += 1) {
        result[j] ^= gfMul(generator[j + 1], factor);
      }
    }
  }
  return result;
}

function totalDataCodewords(versionIndex: number): number {
  let total = 0;
  for (const [count, dataLen] of VERSION_INFO[versionIndex].blocks) {
    total += count * dataLen;
  }
  return total;
}

function selectVersion(byteLength: number): number {
  for (let version = 1; version <= VERSION_INFO.length; version += 1) {
    const countBits = version <= 9 ? 8 : 16;
    const capacityBits = totalDataCodewords(version - 1) * 8;
    if (4 + countBits + byteLength * 8 <= capacityBits) {
      return version;
    }
  }
  throw new Error(`QR payload too long (${byteLength} bytes)`);
}

function encodeDataCodewords(bytes: Uint8Array, version: number): Uint8Array {
  const capacity = totalDataCodewords(version - 1);
  const bits: number[] = [];
  const pushBits = (value: number, length: number) => {
    for (let shift = length - 1; shift >= 0; shift -= 1) {
      bits.push((value >>> shift) & 1);
    }
  };

  // Byte mode indicator (0100)
  pushBits(0b0100, 4);
  pushBits(bytes.length, version <= 9 ? 8 : 16);
  for (const byte of bytes) {
    pushBits(byte, 8);
  }

  // Terminator (up to 4 zero bits)
  const capacityBits = capacity * 8;
  const terminator = Math.min(4, capacityBits - bits.length);
  pushBits(0, terminator);

  // Align to byte boundary
  while (bits.length % 8 !== 0) bits.push(0);

  const codewords = new Uint8Array(capacity);
  let byteIndex = 0;
  for (let i = 0; i < bits.length; i += 8) {
    let value = 0;
    for (let bit = 0; bit < 8; bit += 1) {
      value = (value << 1) | bits[i + bit];
    }
    codewords[byteIndex] = value;
    byteIndex += 1;
  }

  const padBytes = [0xec, 0x11];
  let padIndex = 0;
  while (byteIndex < capacity) {
    codewords[byteIndex] = padBytes[padIndex & 1];
    byteIndex += 1;
    padIndex += 1;
  }
  return codewords;
}

function interleaveWithEc(dataCodewords: Uint8Array, version: number): Uint8Array {
  const spec = VERSION_INFO[version - 1];
  const dataBlocks: Uint8Array[] = [];
  const ecBlocks: Uint8Array[] = [];

  let offset = 0;
  for (const [count, dataLen] of spec.blocks) {
    for (let b = 0; b < count; b += 1) {
      const slice = dataCodewords.subarray(offset, offset + dataLen);
      offset += dataLen;
      dataBlocks.push(slice);
      ecBlocks.push(rsRemainder(slice, spec.ecPerBlock));
    }
  }

  const output = new Uint8Array(spec.totalCodewords);
  let outIndex = 0;
  const maxDataLen = Math.max(...dataBlocks.map((block) => block.length));
  for (let i = 0; i < maxDataLen; i += 1) {
    for (const block of dataBlocks) {
      if (i < block.length) {
        output[outIndex] = block[i];
        outIndex += 1;
      }
    }
  }
  for (let i = 0; i < spec.ecPerBlock; i += 1) {
    for (const block of ecBlocks) {
      output[outIndex] = block[i];
      outIndex += 1;
    }
  }
  return output;
}

function bchFormatBits(mask: number): number {
  // Error correction level M = 00
  const data = (0b00 << 3) | (mask & 0b111);
  let rem = data << 10;
  for (let i = 4; i >= 0; i -= 1) {
    if (rem & (1 << (i + 10))) {
      rem ^= 0x537 << i;
    }
  }
  return ((data << 10) | rem) ^ 0x5412;
}

function bchVersionBits(version: number): number {
  let rem = version << 12;
  for (let i = 5; i >= 0; i -= 1) {
    if (rem & (1 << (i + 12))) {
      rem ^= 0x1f25 << i;
    }
  }
  return (version << 12) | rem;
}

function buildBaseMatrix(version: number): {
  size: number;
  modules: boolean[][];
  isFunction: boolean[][];
} {
  const size = version * 4 + 17;
  const modules: boolean[][] = Array.from({ length: size }, () => Array<boolean>(size).fill(false));
  const isFunction: boolean[][] = Array.from({ length: size }, () => Array<boolean>(size).fill(false));

  const setFn = (row: number, col: number, dark: boolean) => {
    if (row < 0 || col < 0 || row >= size || col >= size) return;
    modules[row][col] = dark;
    isFunction[row][col] = true;
  };

  // Finder patterns + separators
  const drawFinder = (centerRow: number, centerCol: number) => {
    for (let dy = -4; dy <= 4; dy += 1) {
      for (let dx = -4; dx <= 4; dx += 1) {
        const dist = Math.max(Math.abs(dx), Math.abs(dy));
        const dark = dist !== 2 && dist !== 4;
        setFn(centerRow + dy, centerCol + dx, dark);
      }
    }
  };
  drawFinder(3, 3);
  drawFinder(3, size - 4);
  drawFinder(size - 4, 3);

  // Timing patterns
  for (let i = 0; i < size; i += 1) {
    if (!isFunction[6][i]) setFn(6, i, i % 2 === 0);
    if (!isFunction[i][6]) setFn(i, 6, i % 2 === 0);
  }

  // Alignment patterns
  const centers = ALIGNMENT_PATTERNS[version - 1];
  for (let i = 0; i < centers.length; i += 1) {
    for (let j = 0; j < centers.length; j += 1) {
      const isCorner =
        (i === 0 && j === 0)
        || (i === 0 && j === centers.length - 1)
        || (i === centers.length - 1 && j === 0);
      if (isCorner) continue;
      const cy = centers[i];
      const cx = centers[j];
      for (let dy = -2; dy <= 2; dy += 1) {
        for (let dx = -2; dx <= 2; dx += 1) {
          const dist = Math.max(Math.abs(dx), Math.abs(dy));
          setFn(cy + dy, cx + dx, dist !== 1);
        }
      }
    }
  }

  // Reserve format info areas + dark module
  for (let i = 0; i <= 8; i += 1) {
    if (i !== 6) {
      setFn(8, i, false);
      setFn(i, 8, false);
    }
  }
  for (let i = size - 8; i < size; i += 1) {
    setFn(8, i, false);
    setFn(i, 8, false);
  }
  setFn(size - 8, 8, true);

  // Version information (versions >= 7)
  if (version >= 7) {
    const bits = bchVersionBits(version);
    for (let i = 0; i < 18; i += 1) {
      const dark = ((bits >>> i) & 1) !== 0;
      const a = size - 11 + (i % 3);
      const b = Math.floor(i / 3);
      setFn(a, b, dark);
      setFn(b, a, dark);
    }
  }

  return { size, modules, isFunction };
}

function writeFormatInfo(modules: boolean[][], size: number, mask: number) {
  const bits = bchFormatBits(mask);
  const bitAt = (i: number) => ((bits >>> i) & 1) !== 0;

  // Top-left around finder
  for (let i = 0; i <= 5; i += 1) modules[i][8] = bitAt(i);
  modules[7][8] = bitAt(6);
  modules[8][8] = bitAt(7);
  modules[8][7] = bitAt(8);
  for (let i = 9; i < 15; i += 1) modules[8][14 - i] = bitAt(i);

  // Split across top-right and bottom-left
  for (let i = 0; i < 8; i += 1) modules[8][size - 1 - i] = bitAt(i);
  for (let i = 8; i < 15; i += 1) modules[size - 15 + i][8] = bitAt(i);
}

function placeDataBits(modules: boolean[][], isFunction: boolean[][], codewords: Uint8Array) {
  const size = modules.length;
  let bitIndex = 0;
  const totalBits = codewords.length * 8;

  for (let right = size - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5;
    const upward = (((right + 1) & 2) === 0);
    for (let vert = 0; vert < size; vert += 1) {
      const row = upward ? size - 1 - vert : vert;
      for (let dx = 0; dx < 2; dx += 1) {
        const col = right - dx;
        if (isFunction[row][col]) continue;
        let dark = false;
        if (bitIndex < totalBits) {
          dark = ((codewords[bitIndex >>> 3] >>> (7 - (bitIndex & 7))) & 1) !== 0;
          bitIndex += 1;
        }
        modules[row][col] = dark;
      }
    }
  }
}

function maskBit(mask: number, row: number, col: number): boolean {
  switch (mask) {
    case 0: return (row + col) % 2 === 0;
    case 1: return row % 2 === 0;
    case 2: return col % 3 === 0;
    case 3: return (row + col) % 3 === 0;
    case 4: return (Math.floor(row / 2) + Math.floor(col / 3)) % 2 === 0;
    case 5: return ((row * col) % 2) + ((row * col) % 3) === 0;
    case 6: return (((row * col) % 2) + ((row * col) % 3)) % 2 === 0;
    default: return (((row + col) % 2) + ((row * col) % 3)) % 2 === 0;
  }
}

function applyMask(
  base: boolean[][],
  isFunction: boolean[][],
  mask: number,
): boolean[][] {
  const size = base.length;
  const masked: boolean[][] = Array.from({ length: size }, (_, row) =>
    Array.from({ length: size }, (_, col) =>
      isFunction[row][col] ? base[row][col] : base[row][col] !== maskBit(mask, row, col),
    ),
  );
  writeFormatInfo(masked, size, mask);
  return masked;
}

function penaltyScore(modules: boolean[][]): number {
  const size = modules.length;
  let score = 0;

  // Rule 1: adjacent runs of >= 5 same-color modules
  for (let row = 0; row < size; row += 1) {
    let runColor = modules[row][0];
    let runLen = 1;
    for (let col = 1; col < size; col += 1) {
      if (modules[row][col] === runColor) {
        runLen += 1;
        if (runLen === 5) score += 3;
        else if (runLen > 5) score += 1;
      } else {
        runColor = modules[row][col];
        runLen = 1;
      }
    }
  }
  for (let col = 0; col < size; col += 1) {
    let runColor = modules[0][col];
    let runLen = 1;
    for (let row = 1; row < size; row += 1) {
      if (modules[row][col] === runColor) {
        runLen += 1;
        if (runLen === 5) score += 3;
        else if (runLen > 5) score += 1;
      } else {
        runColor = modules[row][col];
        runLen = 1;
      }
    }
  }

  // Rule 2: 2x2 blocks of same color
  for (let row = 0; row < size - 1; row += 1) {
    for (let col = 0; col < size - 1; col += 1) {
      const color = modules[row][col];
      if (
        color === modules[row][col + 1]
        && color === modules[row + 1][col]
        && color === modules[row + 1][col + 1]
      ) {
        score += 3;
      }
    }
  }

  // Rule 3: finder-like 1:1:3:1:1 patterns in rows/cols
  const hasFinderLike = (line: boolean[], start: number) =>
    (line[start] && !line[start + 1] && line[start + 2] && line[start + 3] && line[start + 4]
      && !line[start + 5] && line[start + 6] && !line[start + 7] && !line[start + 8] && !line[start + 9] && !line[start + 10])
    || (!line[start] && !line[start + 1] && !line[start + 2] && !line[start + 3] && line[start + 4]
      && !line[start + 5] && line[start + 6] && line[start + 7] && line[start + 8] && !line[start + 9] && line[start + 10]);

  for (let row = 0; row < size; row += 1) {
    for (let col = 0; col <= size - 11; col += 1) {
      if (hasFinderLike(modules[row], col)) score += 40;
    }
  }
  const colLine = new Array<boolean>(size);
  for (let col = 0; col < size; col += 1) {
    for (let row = 0; row < size; row += 1) colLine[row] = modules[row][col];
    for (let row = 0; row <= size - 11; row += 1) {
      if (hasFinderLike(colLine, row)) score += 40;
    }
  }

  // Rule 4: dark/light balance
  let darkCount = 0;
  for (let row = 0; row < size; row += 1) {
    for (let col = 0; col < size; col += 1) {
      if (modules[row][col]) darkCount += 1;
    }
  }
  const total = size * size;
  const k = Math.floor(Math.abs(darkCount * 20 - total * 10) / total);
  score += k * 10;

  return score;
}

export function encodeQrCode(text: string): QrMatrix {
  const bytes = new TextEncoder().encode(text);
  const version = selectVersion(bytes.length);
  const dataCodewords = encodeDataCodewords(bytes, version);
  const finalCodewords = interleaveWithEc(dataCodewords, version);
  const { size, modules, isFunction } = buildBaseMatrix(version);
  placeDataBits(modules, isFunction, finalCodewords);

  let bestMask = 0;
  let bestScore = Number.POSITIVE_INFINITY;
  let bestModules = modules;
  for (let mask = 0; mask < 8; mask += 1) {
    const candidate = applyMask(modules, isFunction, mask);
    const score = penaltyScore(candidate);
    if (score < bestScore) {
      bestScore = score;
      bestMask = mask;
      bestModules = candidate;
    }
  }
  void bestMask;
  return { size, modules: bestModules };
}

/** Builds a compact SVG path for all dark QR modules with quiet-zone offset. */
export function qrSvgPath(matrix: QrMatrix, quietZone = 4): string {
  const parts: string[] = [];
  const { size, modules } = matrix;
  for (let row = 0; row < size; row += 1) {
    let col = 0;
    while (col < size) {
      if (!modules[row][col]) {
        col += 1;
        continue;
      }
      const start = col;
      while (col < size && modules[row][col]) col += 1;
      const run = col - start;
      parts.push(`M${start + quietZone} ${row + quietZone}h${run}v1h-${run}z`);
    }
  }
  return parts.join("");
}
