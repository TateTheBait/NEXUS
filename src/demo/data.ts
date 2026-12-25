// Browser demo only: invented sample files. Hosts end in .example, which is
// reserved and never belongs to anyone.
import type { AutomationRule, ConnectionProfile, SavedSearch } from "../types/nexus";
import { bytesOf, makeNode, Space, type DemoNode } from "./vfs";

const KB = 1024;
const MB = 1024 * KB;
const GB = 1024 * MB;
const DAY = 86_400_000;

export const DEMO_CODE = "123456";
export const DEMO_ZIP_PASSWORD = "nexus";
export const HOME = "C:\\Users\\Demo";

export function buildSample() {
  const now = Date.now();
  const at = (days: number) => ({ modified: now - Math.round(days * DAY), created: now - Math.round((days + 1) * DAY) });
  // Children are attached per Space, so every builder takes the one it is for.
  const kit = (s: Space) => {
    const dir = (name: string, days: number, kids: DemoNode[], extra: Partial<DemoNode> = {}) => {
      const d = makeNode(name, true, { ...at(days), ...extra });
      for (const k of kids) s.attach(d, k);
      return d;
    };
    const file = (name: string, size: number, days: number, extra: Partial<DemoNode> = {}) => makeNode(name, false, { size: Math.round(size), ...at(days), ...extra });
    const text = (name: string, body: string, days: number, extra: Partial<DemoNode> = {}) => file(name, bytesOf(body), days, { text: body, ...extra });
    const photo = (name: string, art: number, days: number, extra: Partial<DemoNode> = {}) => file(name, 2.1 * MB + ((art * 7919) % 3000) * KB, days, { art, tag: `art${art}`, ...extra });
    return { dir, file, text, photo };
  };

  const html = (v: string) => `<!doctype html>\n<html lang="en">\n  <head>\n    <meta charset="utf-8" />\n    <title>Northwind Studio</title>\n    <link rel="stylesheet" href="css/site.css" />\n  </head>\n  <body>\n    <h1>Northwind Studio</h1>\n    <p>${v}</p>\n    <script src="js/app.js"></script>\n  </body>\n</html>\n`;
  const css = `:root {\n  --ink: #14181f;\n  --paper: #f7f7f5;\n}\n\nbody {\n  margin: 4rem auto;\n  max-width: 60ch;\n  color: var(--ink);\n  background: var(--paper);\n}\n`;
  const js = `const year = document.querySelector("#year");\nif (year) year.textContent = new Date().getFullYear();\n`;
  const about = `<h1>About us</h1>\n<p>Three people, two cameras and a very patient dog.</p>\n`;

  // ---- This PC ----
  const c = makeNode("C:", true, at(400));
  const d = makeNode("D:", true, at(300));
  const e = makeNode("E:", true, at(90));
  const local = new Space("local", new Map([["C:\\", c], ["D:\\", d], ["E:\\", e]]), true);
  const { dir, file, text, photo } = kit(local);
  const put = (root: DemoNode, kids: DemoNode[]) => kids.forEach((k) => local.attach(root, k));

  const zip = new Space("zip", new Map(), false);
  const z = kit(zip);
  const pressKit = z.dir("", 20, [
    z.text("README.txt", "Press kit for Northwind Studio.\nUse the logos on light or dark backgrounds.\n", 20),
    z.dir("logos", 20, [z.photo("logo-dark.png", 41, 20), z.photo("logo-light.png", 42, 20)]),
    z.dir("photos", 20, [z.photo("studio.jpg", 43, 20), z.photo("team.jpg", 44, 20)]),
  ]);
  const secret = z.dir("", 12, [
    z.text("how-to-open.txt", `This file isn't protected. The sample password for the others is: ${DEMO_ZIP_PASSWORD}\n`, 12),
    z.text("contract-draft.txt", "Sample contract, draft 3.\nThis is demo text with no legal meaning.\n", 12, { locked: true }),
    z.text("budget.csv", "item,cost\nCamera,1800\nLights,420\nTripod,95\n", 12, { locked: true }),
  ]);
  const setup = { tag: "setup-installer" };

  put(c, [
    dir("Program Files", 200, [
      dir("Pixel Editor", 60, [file("PixelEditor.exe", 184 * MB, 60), file("core.dll", 96 * MB, 60), file("brushes.pak", 310 * MB, 60)]),
      dir("Media Player", 120, [file("player.exe", 42 * MB, 120), file("codecs.dll", 28 * MB, 120)]),
      dir("Orbit Racer", 30, [file("OrbitRacer.exe", 88 * MB, 30), file("tracks.pak", 11.4 * GB, 30), file("cars.pak", 6.2 * GB, 30), file("audio.pak", 2.1 * GB, 30)]),
    ]),
    dir("Windows", 15, [
      dir("System32", 15, [file("kernel.dll", 812 * KB, 15), file("drivers.dat", 1.9 * GB, 15), file("imaging.wim", 4.6 * GB, 80)]),
      dir("Fonts", 200, [file("sans.ttf", 940 * KB, 200), file("mono.ttf", 610 * KB, 200)]),
      dir("Logs", 1, [text("update.log", Array.from({ length: 60 }, (_, i) => `2026-12-${String(1 + (i % 20)).padStart(2, "0")} 03:${String(i).padStart(2, "0")}:12  ${i % 17 === 0 ? "WARN  retrying download" : "INFO  component up to date"}`).join("\n"), 1)]),
    ]),
    file("pagefile.sys", 8 * GB, 0.1, { hidden: true }),
    dir("Users", 300, [
      dir("Demo", 0.2, [
        dir("Desktop", 0.5, [
          text("Start here.txt", "Welcome to the NEXUS browser demo.\n\nThese files are samples that exist only in this page.\n\nThings to try:\n  - Select a folder and press Shift+F6 to copy it to the other pane\n  - Analyze D:\\ to see what uses the space\n  - Connect to the sample web server and compare it with D:\\Projects\\Website\n  - Open Press Kit.zip in Downloads like a folder\n", 0.5),
          file("Screenshot 2026-12-18.png", 1.2 * MB, 2.5, { art: 12 }),
          text("todo.md", "# This week\n\n- [x] Send invoice 1042\n- [ ] Back up the NAS\n- [ ] Publish the new site\n- [ ] Clear out Downloads\n", 1),
        ]),
        dir("Documents", 1, [
          dir("Invoices", 3, [
            file("Invoice 1040.docx", 48 * KB, 70, { doc: true, text: "Invoice 1040\nNorthwind Studio\n\nPhotography, half day: 450.00\nEditing: 120.00\nTotal: 570.00\n" }),
            file("Invoice 1041.docx", 47 * KB, 38, { doc: true, text: "Invoice 1041\nNorthwind Studio\n\nWebsite update: 300.00\nTotal: 300.00\n" }),
            file("Invoice 1042.docx", 49 * KB, 3, { doc: true, text: "Invoice 1042\nNorthwind Studio\n\nEvent photography: 900.00\nTravel: 60.00\nTotal: 960.00\n" }),
          ]),
          file("Budget 2026.xlsx", 86 * KB, 9, {
            sheets: {
              Summary: [["Month", "Income", "Costs", "Left"], ["October", "4200", "2650", "1550"], ["November", "3900", "2410", "1490"], ["December", "5100", "3020", "2080"]],
              Equipment: [["Item", "Bought", "Price"], ["Camera body", "2026-02-11", "1800"], ["Tripod", "2026-03-02", "95"], ["Light panel", "2026-06-19", "210"]],
            },
          }),
          text("Meeting notes.md", "# Studio meeting\n\n**Decided**\n\n1. The new site goes live in January.\n2. Old footage moves to the NAS.\n3. Invoice reminders are sent on the 1st.\n", 6),
          text("contacts.csv", "name,role,email\nSam,Editor,sam@studio.example\nJo,Producer,jo@studio.example\n", 40),
          file("Handbook.pdf", 5.4 * MB, 110),
        ]),
        dir("Downloads", 0.3, [
          file("Press Kit.zip", 9.8 * MB, 20, { archive: { root: pressKit, format: "ZIP" } }),
          file("Protected files.zip", 14 * KB, 12, { archive: { root: secret, format: "ZIP", password: DEMO_ZIP_PASSWORD } }),
          file("editor-setup.exe", 212 * MB, 45, setup),
          file("editor-setup (1).exe", 212 * MB, 44, setup),
          file("linux-desktop.iso", 5.8 * GB, 75),
          photo("IMG_2201.jpg", 21, 8),
          photo("IMG_2202.jpg", 22, 8),
          photo("IMG_2203.jpg", 23, 8),
          text("settings.json", JSON.stringify({ theme: "dark", density: "compact", panes: 2, recent: ["C:\\Users\\Demo", "D:\\Projects"] }), 4),
        ]),
        dir("Music", 50, [
          file("Demo tone A.wav", 88 * KB, 50, { tone: 440 }),
          file("Demo tone E.wav", 88 * KB, 50, { tone: 659 }),
          dir("Albums", 90, [file("01 Harbour.flac", 34 * MB, 90), file("02 Low Sun.flac", 41 * MB, 90), file("03 Last Train.flac", 29 * MB, 90)]),
        ]),
        dir("Pictures", 2, [
          dir("Mountains", 33, [1, 2, 3, 4, 5, 6, 7, 8].map((i) => photo(`Ridge ${String(i).padStart(2, "0")}.jpg`, i, 33 + i / 10))),
          dir("From phone", 8, [photo("IMG_2201.jpg", 21, 8), photo("IMG_2199.jpg", 31, 9), photo("IMG_2200.jpg", 32, 9)]),
          photo("Wallpaper.png", 9, 60),
        ]),
        dir("Videos", 14, [file("Holiday cut.mp4", 1.7 * GB, 14), file("Clip 003.mov", 640 * MB, 26)]),
        dir("AppData", 0.2, [dir("Cache", 0.2, [file("thumbs.db", 390 * MB, 0.2), file("web.dat", 1.3 * GB, 0.2)])], { hidden: true }),
      ]),
    ]),
  ]);

  put(d, [
    dir("Projects", 1, [
      dir("Website", 1, [
        text("index.html", html("New season, new work. Bookings are open for spring."), 1),
        text("about.html", about, 40),
        dir("css", 12, [text("site.css", css, 12)]),
        dir("js", 40, [text("app.js", js, 40)]),
        dir("images", 5, [photo("hero.jpg", 51, 5), photo("studio.jpg", 43, 40)]),
        text("notes-not-uploaded.txt", "Only on this PC. The comparison shows it as “Only left”.\n", 1),
      ]),
      dir("Weather CLI", 22, [
        text("Cargo.toml", '[package]\nname = "weather"\nversion = "0.2.0"\nedition = "2024"\n\n[dependencies]\nserde = "1"\n', 22),
        dir("src", 22, [text("main.rs", 'fn main() {\n    let city = std::env::args().nth(1).unwrap_or_else(|| "Oslo".into());\n    println!("Forecast for {city}: bring a coat");\n}\n', 22)]),
        dir("target", 22, [file("weather.exe", 9 * MB, 22), file("incremental.bin", 740 * MB, 22)]),
      ]),
    ]),
    dir("Footage", 26, [
      dir("Harbour shoot", 26, [file("A001.mov", 18.6 * GB, 26, { tag: "a001" }), file("A002.mov", 22.3 * GB, 26), file("A003.mov", 9.7 * GB, 26)]),
      dir("Exports", 13, [file("Harbour master.mp4", 6.4 * GB, 13), file("Harbour preview.mp4", 480 * MB, 13), file("A001 copy.mov", 18.6 * GB, 13, { tag: "a001" })]),
    ]),
    dir("Virtual machines", 48, [file("lab.vhdx", 41 * GB, 48), file("lab-old.vhdx", 27 * GB, 160)]),
    dir("Backups", 31, [file("photos-2025.7z", 12.8 * GB, 340), file("documents-2025.tar.zst", 890 * MB, 340)]),
  ]);
  put(e, [text("read me.txt", "A sample USB stick (exFAT): it has no Recycle Bin, so deleting here is permanent.\n", 90), dir("Transfer", 20, [file("slides.pptx", 24 * MB, 20), file("clip.mp4", 380 * MB, 20)])]);

  // ---- Sample web server ----
  const web = new Space("sftp:1", new Map([["/", makeNode("/", true, at(500))]]), false);
  const w = kit(web);
  const webRoot = web.roots.get("/")!;
  [
    w.dir("etc", 200, [w.text("nginx.conf", "server {\n  listen 80;\n  root /var/www/site;\n  index index.html;\n}\n", 200), w.text("hostname", "web\n", 500)]),
    w.dir("home", 300, [w.dir("deploy", 2, [w.text(".profile", 'export PATH="$HOME/bin:$PATH"\n', 300), w.text("deploy.sh", "#!/bin/sh\nset -e\nrsync -a build/ /var/www/site/\n", 60, { mode: 0o755 })])]),
    w.dir("var", 300, [
      w.dir("log", 0.1, [w.text("access.log", Array.from({ length: 80 }, (_, i) => `192.0.2.${10 + (i % 40)} - - "GET ${["/", "/about.html", "/css/site.css", "/images/hero.jpg"][i % 4]} HTTP/1.1" ${i % 23 === 0 ? 404 : 200}`).join("\n"), 0.1)]),
      w.dir("www", 30, [
        w.dir("site", 30, [
          w.text("index.html", html("Autumn work is online."), 30),
          w.text("about.html", about, 40),
          w.dir("css", 12, [w.text("site.css", css, 12)]),
          w.dir("js", 40, [w.text("app.js", js, 40)]),
          w.dir("images", 40, [w.photo("studio.jpg", 43, 40)]),
          w.text("robots.txt", "User-agent: *\nAllow: /\n", 200),
        ]),
      ]),
    ]),
  ].forEach((n) => web.attach(webRoot, n));

  // ---- Sample NAS share ----
  const nas = new Space("smb:2", new Map([["\\\\nas.example\\media\\", makeNode("media", true, at(600))]]), true);
  const s = kit(nas);
  const nasRoot = [...nas.roots.values()][0]!;
  [
    s.dir("Films", 150, [s.file("Night Ferry.mkv", 14.2 * GB, 150), s.file("Paper Boats.mkv", 9.1 * GB, 210)]),
    s.dir("Photo archive", 33, [s.dir("Mountains", 33, [1, 2, 3, 4].map((i) => s.photo(`Ridge ${String(i).padStart(2, "0")}.jpg`, i, 33 + i / 10)))]),
    s.dir("Studio backup", 13, [s.file("Harbour master.mp4", 6.4 * GB, 13)]),
  ].forEach((n) => nas.attach(nasRoot, n));

  // ---- Sample two-factor server ----
  const vault = new Space("sftp:3", new Map([["/", makeNode("/", true, at(500))]]), false);
  const v = kit(vault);
  [v.text("welcome.txt", "You answered the server's one-time-code question.\n", 5), v.dir("snapshots", 1, [v.file("2026-12-01.tar.zst", 3.1 * GB, 20), v.file("2026-12-08.tar.zst", 3.2 * GB, 13), v.file("2026-12-15.tar.zst", 3.2 * GB, 6)])].forEach((n) => vault.attach(vault.roots.get("/")!, n));

  // ---- Sample WebDAV folder ----
  const cloud = new Space("webdav:4", new Map([["/", makeNode("/", true, at(400))]]), false);
  const wd = kit(cloud);
  [
    wd.dir("Shared with me", 3, [wd.text("Trip plan.md", "# Trip plan\n\n- Ferry at 9:40\n- Lunch in the old harbour\n- Back by seven\n", 3)]),
    wd.dir("Phone uploads", 1, [1, 2, 3].map((i) => wd.photo(`2026-12-${10 + i}.jpg`, 20 + i, i))),
    wd.text("Welcome.txt", "This is a sample folder on a made-up WebDAV server.\n", 60),
  ].forEach((n) => cloud.attach(cloud.roots.get("/")!, n));

  // ---- Sample web host (FTP) ----
  const host = new Space("ftp:5", new Map([["/", makeNode("/", true, at(700))]]), false);
  const h = kit(host);
  [
    h.dir("public_html", 90, [h.text("index.html", html("An older site, still on FTP."), 90), h.photo("banner.jpg", 11, 90)]),
    h.dir("logs", 2, [h.text("error.log", "No errors.\n", 2)]),
  ].forEach((n) => host.attach(host.roots.get("/")!, n));

  // ---- Sample bucket (S3) ----
  const store = new Space("s3:6", new Map([["/", makeNode("/", true, at(400))]]), false);
  const k = kit(store);
  [
    k.dir("sample-photos", 200, [k.dir("2026", 30, [k.photo("harbour.jpg", 31, 30), k.photo("lighthouse.jpg", 32, 28)])]),
    k.dir("sample-site", 150, [k.text("index.html", html("A site served straight from a bucket."), 150), k.text("robots.txt", "User-agent: *\n", 150)]),
  ].forEach((n) => store.attach(store.roots.get("/")!, n));

  const profile = (id: number, p: Partial<ConnectionProfile>): ConnectionProfile => ({ id, protocol: "sftp", name: "", host: "", port: 22, username: "demo", auth: "agent", keyPath: null, startPath: null, rememberSecret: false, lastConnectedAt: null, ...p });
  const connections: ConnectionProfile[] = [
    profile(1, { name: "Sample web server", host: "web.example", username: "deploy", startPath: "/var/www/site" }),
    profile(2, { protocol: "smb", name: "Sample NAS", host: "nas.example", port: 445, username: "", auth: "windows", startPath: "media" }),
    profile(3, { name: "Sample vault (two-factor)", host: "vault.example" }),
    profile(4, { protocol: "webdav", name: "Sample cloud", host: "https://cloud.example/dav/files/demo/", port: 443, auth: "password" }),
    profile(5, { protocol: "ftps", name: "Sample web host", host: "ftp.example", port: 21, auth: "password" }),
    profile(6, { protocol: "s3", name: "Sample buckets", host: "https://storage.example/", port: 443, username: "SAMPLEKEY", auth: "password" }),
  ];
  const rules: AutomationRule[] = [
    { id: 1, name: "Photos out of Downloads", enabled: true, sourceProvider: "local", sourcePath: `${HOME}\\Downloads`, pattern: "*.jpg", matchCase: false, minAgeMinutes: 5, action: "move", destProvider: "local", destPath: `${HOME}\\Pictures\\From phone`, conflict: "keep_both", intervalMinutes: 0, lastRun: null, lastResult: null },
  ];
  const searches: SavedSearch[] = [{ id: 1, name: "Files that mention “invoice”", providerId: "local", path: HOME, query: "", content: "invoice", matchCase: false, kind: "all" }];
  return { local, servers: new Map([[1, web], [2, nas], [3, vault], [4, cloud], [5, host], [6, store]]), connections, rules, searches };
}
