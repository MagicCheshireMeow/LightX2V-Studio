// 将 frontend/locales/{en,zh-TW}.json 压缩为外挂语言包 dist/locales/*.json.br
// 可选步骤；需要 Node.js 18+（使用内置 zlib Brotli）。
const fs = require("fs");
const path = require("path");
const zlib = require("zlib");

const root = path.resolve(__dirname, "..");
const srcDir = path.join(root, "frontend", "locales");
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
