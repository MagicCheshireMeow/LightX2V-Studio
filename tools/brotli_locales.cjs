// 将 locales/{en,zh-TW}.json 压缩为外挂语言包 dist/locales/*.json.br，
// 同时将内置简体中文 locales/zh-CN.json 以最高压缩率（q11）同步为 locales/zh-CN.json.br（编译期内嵌）。
// 可选步骤；需要 Node.js 18+（使用内置 zlib Brotli）。
const fs = require("fs");
const path = require("path");
const zlib = require("zlib");

const root = path.resolve(__dirname, "..");
const srcDir = path.join(root, "locales");
const outDir = path.join(root, "dist", "locales");
fs.mkdirSync(outDir, { recursive: true });

for (const code of ["en", "zh-TW"]) {
  const raw = fs.readFileSync(path.join(srcDir, `${code}.json`));
  const br = zlib.brotliCompressSync(raw, {
    params: {
      [zlib.constants.BROTLI_PARAM_QUALITY]: 5,
      [zlib.constants.BROTLI_PARAM_LGWIN]: 22,
      [zlib.constants.BROTLI_PARAM_MODE]: zlib.constants.BROTLI_MODE_TEXT,
    },
  });
  fs.writeFileSync(path.join(outDir, `${code}.json.br`), br);
  console.log(`${code}.json -> ${code}.json.br (${raw.length} -> ${br.length} bytes)`);
}

// 内置简体中文：locale.rs 通过 include_bytes! 内嵌，任何改动 zh-CN.json 后都必须同步重新生成
{
  const raw = fs.readFileSync(path.join(srcDir, "zh-CN.json"));
  const br = zlib.brotliCompressSync(raw, {
    params: {
      [zlib.constants.BROTLI_PARAM_QUALITY]: 11,
      [zlib.constants.BROTLI_PARAM_LGWIN]: 22,
      [zlib.constants.BROTLI_PARAM_MODE]: zlib.constants.BROTLI_MODE_TEXT,
    },
  });
  const out = path.join(srcDir, "zh-CN.json.br");
  const prev = fs.existsSync(out) ? fs.readFileSync(out) : null;
  if (!prev || !prev.equals(br)) fs.writeFileSync(out, br);
  console.log(`zh-CN.json -> locales/zh-CN.json.br (${raw.length} -> ${br.length} bytes)`);
}
