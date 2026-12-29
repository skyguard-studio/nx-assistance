// Writes THIRD-PARTY-NOTICES.txt: the licences of all that goes inside the two
// applications and is not ours. Both show it, so it has to be made again when
// a library changes: with --comprobar it only tells whether it is up to date.
//
//   node scripts/licencias.mjs
import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const result = join(root, "THIRD-PARTY-NOTICES.txt");
const ourText = (file) => ({ text: read(join(root, "scripts/licencias", file)), ofPart: false });

// Those that come without the text of their licence. A crate means the text of
// that one, which is of the same authors.
const missing = {
  "alloc-stdlib": { crate: "alloc-no-stdlib" },
  is: { crate: "str0m" },
  "precis-core": { file: "precis.txt" },
  "precis-profiles": { file: "precis.txt" },
  "str0m-proto": { crate: "str0m" },
  "str0m-wincrypto": { crate: "str0m" },
  "webview2-com": { file: "webview2-rs.txt" },
  "webview2-com-sys": { file: "webview2-rs.txt" },
};
// What Cargo does not know of.
const others = [
  {
    name: "Biblioteca estándar de Rust",
    licence: "MIT OR Apache-2.0",
    from: "https://www.rust-lang.org",
    texts: [ourText("rust.txt")],
  },
  {
    name: "Microsoft Edge WebView2 SDK (WebView2Loader)",
    licence: "BSD-3-Clause",
    from: "https://www.nuget.org/packages/Microsoft.Web.WebView2",
    texts: [ourText("webview2.txt")],
  },
];

const isLicence = (name) => /^(licen[sc]e|copying|unlicense)/i.test(name);
const isLicences = (folder) => /^licenses$/i.test(folder);
const isMit = (text) => /permission is hereby granted, free of charge/i.test(text);

function read(file) {
  const lines = readFileSync(file, "utf8").replace(/^\uFEFF/, "").split(/\r?\n/);
  const text = lines.map((line) => line.trimEnd()).join("\n");
  return text.replace(/^\n+/, "").trimEnd();
}

/** The licences in a folder. `ofPart` are those of what others wrote, further inside. */
function licencesIn(folder) {
  const files = readdirSync(folder, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => ({ name: entry.name, inside: relative(folder, entry.parentPath) }))
    .filter(({ name, inside }) => isLicence(name) || isLicences(inside))
    .map(({ name, inside }) => ({ file: join(inside, name), ofPart: inside !== "" && !isLicences(inside) }));
  files.sort((a, b) => (a.file < b.file ? -1 : 1));
  return files.map(({ file, ofPart }) => ({ text: read(join(folder, file)), ofPart }));
}

/** Where there is a choice, it is the MIT licence. There is none for the parts. */
function chosen(licence, texts) {
  const isChoice = / OR |\//.test(licence) && !/ AND /.test(licence);
  const whole = texts.filter(({ ofPart }) => !ofPart);
  const mit = whole.filter(({ text }) => isMit(text));
  if (whole.length === 0) return [];
  return texts.filter((one) => one.ofPart || !isChoice || mit.length === 0 || mit.includes(one)).map(({ text }) => text);
}

function cargo(...args) {
  const options = { cwd: root, encoding: "utf8", maxBuffer: 1 << 28, stdio: ["ignore", "pipe", "inherit"] };
  return execFileSync("cargo", args, options);
}

function crates() {
  const target = "x86_64-pc-windows-msvc";
  const used = new Set();
  for (const app of ["nx-client", "nx-technician"]) {
    // As `release.ps1` builds them, without what is only used to build.
    const tree = cargo(
      ...["tree", "--locked", "-p", app, "--target", target, "-e", "normal,no-proc-macro"],
      ...["--features", "tauri/custom-protocol", "--prefix", "none", "-f", "{p}"],
    );
    for (const line of tree.split("\n")) {
      const [name, version] = line.split(" ");
      if (version) used.add(`${name} ${version.slice(1)}`);
    }
  }
  const { packages } = JSON.parse(cargo("metadata", "--locked", "--format-version", "1"));
  const folders = new Map(packages.map((p) => [p.name, dirname(p.manifest_path)]));
  return packages
    // Without a source it is ours.
    .filter((p) => p.source && used.has(`${p.name} ${p.version}`))
    .map((p) => {
      const instead = missing[p.name];
      const own = licencesIn(dirname(p.manifest_path));
      if (instead && own.length > 0) throw new Error(`${p.name} ya trae su licencia: sacalo de "missing"`);
      const texts = !instead ? own : instead.file ? [ourText(instead.file)] : licencesIn(folders.get(instead.crate)).filter(({ ofPart }) => !ofPart);
      const from = `https://crates.io/crates/${p.name}/${p.version}`;
      return { name: `${p.name} ${p.version}`, licence: p.license, from, texts };
    });
}

/** What Vite puts in the pages. */
function modules() {
  const found = new Map();
  for (const app of ["client", "technician"]) {
    const folder = join(root, "apps", app);
    const { dependencies } = JSON.parse(readFileSync(join(folder, "package.json"), "utf8"));
    for (const name of Object.keys(dependencies)) {
      const module = join(folder, "node_modules", name);
      const { version, license } = JSON.parse(readFileSync(join(module, "package.json"), "utf8"));
      const from = `https://www.npmjs.com/package/${name}/v/${version}`;
      found.set(`${name} ${version}`, { name: `${name} ${version}`, licence: license, from, texts: licencesIn(module) });
    }
  }
  return [...found.values()];
}

const byName = (a, b) => (a.name.toLowerCase() < b.name.toLowerCase() ? -1 : 1);
const all = [...[...crates(), ...modules()].sort(byName), ...others];
const users = new Map();
for (const { name, licence, texts } of all) {
  const needed = licence ? chosen(licence, texts) : [];
  if (needed.length === 0) throw new Error(`Falta la licencia de ${name} (${licence}): agregala en "missing"`);
  for (const text of new Set(needed)) users.set(text, [...(users.get(text) ?? []), name]);
}

// As wide as the window of the client's application shows it.
const line = "=".repeat(60);
const parts = [
  `NX Assistance: avisos de terceros

Las dos aplicaciones de NX Assistance incluyen estas bibliotecas,
de otros autores. Cada una conserva su licencia, y donde se puede
elegir se usa la MIT. Primero está la lista, y después el texto
de cada licencia. El código fuente de cada una, sin cambios, está
en la dirección que figura debajo de su nombre.`,
  all.map(({ name, licence, from }) => `${name}\n    ${licence}\n    ${from}`).join("\n"),
  ...[...users].map(([text, names]) => `${names.join("\n")}\n\n${text}`),
];
const notices = `${parts.join(`\n\n${line}\n\n`)}\n`;

if (process.argv[2] === "--comprobar") {
  let before = "";
  try {
    before = readFileSync(result, "utf8").replaceAll("\r\n", "\n");
  } catch {}
  if (before !== notices) {
    console.error("THIRD-PARTY-NOTICES.txt no está al día. Se hace con: node scripts/licencias.mjs");
    process.exit(1);
  }
} else {
  writeFileSync(result, notices);
}
console.log(`${all.length} bibliotecas, ${users.size} textos, ${Math.round(notices.length / 1024)} KB`);
