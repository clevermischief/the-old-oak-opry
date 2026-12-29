// Verify the restored JPEG before displaying a picture.
const inflate = async packet => {
  const view = new DataView(packet.buffer, packet.byteOffset, packet.byteLength);
  const offset = 16 + view.getUint32(12);
  const length = view.getUint32(offset);
  const invalid = () => new Error("Invalid compressed picture");
  if (view.getUint32(0) || !(packet[4] & 128) || length < 16384 || length > 262144 ||
      offset + 40 >= packet.length || packet.length >= offset + length || offset + length > 4194304) throw invalid();
  const output = new Uint8Array(offset + length);
  output.set(packet.subarray(0, offset));
  output[4] &= 127;
  const prefix = view.getUint32(offset + 36);
  let cursor = offset + 40;
  if (prefix < 4 || cursor + prefix >= packet.length) throw invalid();
  output.set(packet.subarray(cursor, cursor + prefix), offset);
  cursor += prefix;
  const scan = new Uint8Array(length - prefix - 2);
  let size = 0;
  while (cursor < packet.length) {
    const code = view.getUint16(cursor);
    cursor += 2;
    const count = code & 32767;
    if (!count || size + count > scan.length) throw invalid();
    if (code & 32768) {
      const source = view.getUint32(cursor);
      cursor += 4;
      if (count < 8 || source + count * 8 > size * 8) throw invalid();
      const shift = source % 8;
      for (let i = 0, j = source >>> 3; i < count; i++, j++) {
        scan[size++] = scan[j] << shift | scan[j + 1] >>> (8 - shift);
      }
    } else {
      if (cursor + count > packet.length) throw invalid();
      scan.set(packet.subarray(cursor, cursor + count), size);
      size += count;
      cursor += count;
    }
  }
  let pos = offset + prefix;
  for (let i = 0; i < size; i++) {
    output[pos++] = scan[i];
    if (scan[i] === 255) output[pos++] = 0;
  }
  if (pos + 2 !== output.length) throw invalid();
  output.set([255, 217], pos);
  const actual = new Uint8Array(await crypto.subtle.digest("SHA-256", output.subarray(offset)));
  if (!actual.every((v, i) => v === packet[offset + 4 + i])) throw invalid();
  return output;
};
