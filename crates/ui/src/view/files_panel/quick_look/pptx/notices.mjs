// Preserve dependency notices in the script embedded by include_str!.
import { readFileSync, readdirSync, appendFileSync } from "node:fs";

const { packages } = JSON.parse(readFileSync("package-lock.json"));
const notices = [];
for (const [dir, { version }] of Object.entries(packages)) {
  if (!dir || /^node_modules\/(?:@esbuild\/|esbuild$|playwright-core$)/.test(dir)) continue;
  notices.push(dir.slice("node_modules/".length) + " " + version);
  const files = readdirSync(dir).filter(f => /^(license|notice)(\.|$)/i.test(f));
  if (dir.endsWith("/isarray")) {
    notices.push(readFileSync(dir + "/README.md", "utf8").split("## License")[1]);
    continue;
  }
  if (!files.length) throw Error("Missing license for " + dir);
  if (dir.endsWith("/pptx-renderer")) files.push("THIRD_PARTY_NOTICES.md");
  if (readdirSync(dir).includes("licenses")) {
    files.push(...readdirSync(dir + "/licenses").map(f => "licenses/" + f));
  }
  for (const file of files) notices.push(readFileSync(dir + "/" + file, "utf8").trim());
}
appendFileSync("renderer.min.js", "\n/*!\n" + notices.join("\n\n").replaceAll("*/", "* /").replace(/[ \t]+$/gm, "") + "\n*/\n");
