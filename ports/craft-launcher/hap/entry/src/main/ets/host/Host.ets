// The HarmonyOS half of Craft Launcher's backend: runs what only this system can, for the Rust
// backend that decides what to do.
//
// The Rust UI queues one request line at a time (`id<TAB>kind<TAB>fields…`). This class runs it
// and answers against that id; every policy decision — which release, which checksum, when an
// install counts as done — stays in Rust. Network, files, the package manager and the installer
// hand-off live here because ArkTS is the only side that may use them.

import { bundleManager, common, Want } from "@kit.AbilityKit";
import { BusinessError } from "@kit.BasicServicesKit";
import { Environment, fileIo as fs, fileUri, picker } from "@kit.CoreFileKit";
import { http } from "@kit.NetworkKit";
import { AgcSigner, SignedHapResult, SignerNative } from "./AgcSigner";

export interface LauncherNative extends SignerNative {
  takeFetchRequest: () => string;
  screenshotResult: (id: number, data: Uint8Array) => void;
  screenshotFailed: (id: number) => void;
  takeHostRequest: () => string;
  hostResult: (id: number, status: number, text: string) => void;
  hostProgress: (id: number, done: number, total: number) => void;
  hostControl: (id: number) => number;
  bmStart: (action: number, argument: string) => number;
  bmPoll: () => string;
}

interface BmOutcome {
  effectiveExit: number;
  output: string;
}

/// One download the shell is running, so a cancel or pause can stop it in place.
interface RunningDownload {
  request: http.HttpRequest;
  file: fs.File;
  path: string;
  written: number;
  done: boolean;
}

/// One package-manager run. `action` 1 installs a staged HAP, 2 removes a bundle. Only one `bm`
/// child runs at a time, so a second request waits in `bmQueue`.
interface BmRun {
  action: number;
  argument: string;
  started: boolean;
  resolve: (outcome: BmOutcome) => void;
}

const USER_AGENT = "CraftLauncher-HarmonyOS/1.0";
const CRAFT_APPS_URI = "harbor-craft://apps";

export class HostWorker {
  private readonly context: common.UIAbilityContext;
  private readonly native: LauncherNative;
  private readonly signer: AgcSigner;
  private readonly downloads: Map<number, RunningDownload> = new Map();
  private readonly installedAbilities: Map<string, string> = new Map();
  private bm: BmRun | undefined = undefined;
  private readonly bmQueue: BmRun[] = [];
  private appDownloadDir: string = "";
  private appDownloadDirPromise: Promise<string> | undefined = undefined;

  constructor(context: common.UIAbilityContext, rawNative: ESObject) {
    this.context = context;
    this.native = rawNative as LauncherNative;
    this.signer = new AgcSigner(context, this.native);
  }

  /// Runs whatever the Rust backend queued, a few requests per tick, and finishes a running
  /// package-manager job.
  pump(): void {
    if (this.bm !== undefined && !this.bm.started) {
      this.runBm();
    }
    this.pollBm();
    for (let i = 0; i < 4; i++) {
      const line: string = this.native.takeHostRequest();
      if (line.length === 0) {
        return;
      }
      this.dispatch(line);
    }
  }

  private dispatch(line: string): void {
    const fields: string[] = line.split("\t");
    if (fields.length < 2) {
      return;
    }
    const id: number = Number.parseInt(fields[0], 10);
    if (Number.isNaN(id)) {
      return;
    }
    const kind: string = fields[1];
    console.info(`harbor: request ${id} ${kind}`);
    try {
      switch (kind) {
        case "release":
          this.fetchRelease(id, fields[2]);
          break;
        case "download":
          // id, download, offset, max, url, key
          this.download(id, fields[4], Number.parseInt(fields[2], 10), Number.parseInt(fields[3], 10), fields[5]);
          break;
        case "stage":
          this.stage(id, fields[2], fields[3]);
          break;
        case "install":
          this.install(id, fields[2], fields[3]);
          break;
        case "query":
          this.query(id, fields[2]);
          break;
        case "installed":
          this.installed(id, fields.slice(2));
          break;
        case "launch":
          this.launch(id, fields[2]);
          break;
        case "uninstall":
          this.uninstall(id, fields[2]);
          break;
        case "open":
          this.open(id, fields[2]);
          break;
        case "remember":
        case "forget":
          // Installed versions now come directly from bundleManager.getAbilityInfo().
          this.finish(id, 1, "");
          break;
        default:
          this.finish(id, 0, `Craft Launcher doesn't know the request "${kind}"`);
          break;
      }
    } catch (error) {
      this.finish(id, 0, errorMessage(error));
    }
  }

  // ---- release feeds -------------------------------------------------------------------

  private fetchRelease(id: number, url: string): void {
    if (!/^https:\/\//.test(url) && !isLocalTestUrl(url)) {
      this.finish(id, 0, "only HTTPS documents are fetched");
      return;
    }
    const request = http.createHttp();
    request
      .request(url, {
        method: http.RequestMethod.GET,
        header: {
          "Accept": "application/vnd.github+json",
          "User-Agent": USER_AGENT,
        },
        expectDataType: http.HttpDataType.STRING,
        connectTimeout: 20000,
        readTimeout: 30000,
      })
      .then((response: http.HttpResponse) => {
        const code: number = response.responseCode;
        const body: string = typeof response.result === "string" ? (response.result as string) : "";
        console.info(`harbor: document ${id} answered HTTP ${code}, ${body.length} characters`);
        if (code === 200 && body.length > 0) {
          this.finish(id, 1, body);
        } else if (code === 200 || code === 404) {
          // No feed at the pinned tag yet, or an app with no release: the Rust side knows which.
          this.finish(id, 1, "");
        } else {
          this.finish(id, 0, `HTTP ${code}`);
        }
        request.destroy();
      })
      .catch((error: Error) => {
        request.destroy();
        this.finish(id, 0, `couldn't reach the release server (${error.message})`);
      });
  }

  // ---- downloads -----------------------------------------------------------------------

  private download(id: number, url: string, offset: number, max: number, key: string): void {
    this.downloadAsync(id, url, offset, max, key).catch((error: Error) => {
      this.finish(id, 0, errorMessage(error));
    });
  }

  private async ensureAppDownloadDir(): Promise<string> {
    if (this.appDownloadDir.length > 0) {
      try {
        if (fs.accessSync(this.appDownloadDir)) {
          return this.appDownloadDir;
        }
      } catch (_error) {
        this.appDownloadDir = "";
      }
    }
    if (this.appDownloadDirPromise !== undefined) {
      return this.appDownloadDirPromise;
    }
    const pending: Promise<string> = this.resolveAppDownloadDir().finally(() => {
      this.appDownloadDirPromise = undefined;
    });
    this.appDownloadDirPromise = pending;
    return pending;
  }

  private async resolveAppDownloadDir(): Promise<string> {
    try {
      const options: picker.DocumentSaveOptions = new picker.DocumentSaveOptions();
      options.pickerMode = picker.DocumentPickerMode.DOWNLOAD;
      const docPicker: picker.DocumentViewPicker = new picker.DocumentViewPicker(this.context);
      const uris: string[] = await docPicker.save(options);
      if (uris.length === 0 || uris[0].length === 0) {
        throw new Error("DocumentPickerMode.DOWNLOAD returned no URI");
      }
      const dirPath: string = new fileUri.FileUri(uris[0]).path;
      ensureDir(dirPath);
      this.appDownloadDir = dirPath;
      console.info(`harbor: app download dir = ${dirPath}`);
      return dirPath;
    } catch (pickerErr) {
      console.warn(`harbor: DocumentPickerMode.DOWNLOAD failed (${errorMessage(pickerErr)}), trying Download fallback`);
      try {
        const root: string = Environment.getUserDownloadDir();
        const fallback: string = `${root}/${this.context.abilityInfo.bundleName}`;
        ensureDir(fallback);
        this.appDownloadDir = fallback;
        console.info(`harbor: app download dir (fallback) = ${fallback}`);
        return fallback;
      } catch (_fallbackErr) {
        throw new Error(`无法访问系统下载目录：${errorMessage(pickerErr)}`);
      }
    }
  }

  private async downloadAsync(id: number, url: string, offset: number, max: number, key: string): Promise<void> {
    if (!/^https?:\/\//.test(url)) {
      this.finish(id, 0, "the download link is not a web address");
      return;
    }
    const start: number = Number.isNaN(offset) || offset < 0 ? 0 : offset;
    const limit: number = Number.isNaN(max) || max <= 0 ? 512 * 1024 * 1024 : max;
    const dir: string = await this.ensureAppDownloadDir();
    ensureDir(dir);

    const targetName: string = urlFileName(url);
    if (start === 0 && isPlainHapName(targetName)) {
      const cachedPath: string = `${dir}/${targetName}`;
      try {
        if (fs.accessSync(cachedPath)) {
          const stat: fs.Stat = fs.statSync(cachedPath);
          if (stat.size > 0 && stat.size <= limit) {
            console.info(`harbor: reusing cached HAP ${cachedPath} (${stat.size} bytes)`);
            this.native.hostProgress(id, stat.size, stat.size);
            this.finish(id, 1, `${cachedPath}\t${stat.size}`);
            return;
          }
        }
      } catch (_error) {}
    }

    const preControl: number = this.native.hostControl(id);
    if (preControl === 1 || preControl === 2) {
      this.finish(id, preControl === 2 ? 3 : 2, `${start}`);
      return;
    }

    // One file per app, so a paused download resumes into the bytes already there.
    const path: string = `${dir}/${safeKey(key, id)}.hap.part`;
    const file = fs.openSync(path, fs.OpenMode.CREATE | fs.OpenMode.READ_WRITE);
    fs.truncateSync(file.fd, start);
    const running: RunningDownload = { request: http.createHttp(), file, path, written: start, done: false };
    this.downloads.set(id, running);
    let total: number = 0;

    running.request.on("headersReceive", (header: Object) => {
      // A resume the server ignored is the whole file: start over rather than duplicate it.
      const text: string = JSON.stringify(header).toLowerCase();
      if (start > 0 && text.indexOf("content-range") < 0) {
        try {
          fs.truncateSync(running.file.fd, 0);
        } catch (error) {
          console.warn(`harbor: couldn't restart the download: ${errorMessage(error)}`);
        }
        running.written = 0;
      }
    });
    running.request.on("dataReceiveProgress", (info: http.DataReceiveProgressInfo) => {
      if (info.totalSize > 0) {
        total = info.totalSize;
      }
    });
    running.request.on("dataReceive", (chunk: ArrayBuffer) => {
      if (running.done) {
        return;
      }
      const control: number = this.native.hostControl(id);
      if (control === 1 || control === 2) {
        this.stopDownload(id, running, control === 2 ? 3 : 2, control === 2 ? "paused" : "cancelled");
        return;
      }
      if (running.written > limit) {
        this.stopDownload(id, running, 0, "the file is larger than the launcher accepts");
        return;
      }
      try {
        fs.writeSync(running.file.fd, chunk, { offset: running.written });
      } catch (error) {
        this.stopDownload(id, running, 0, `couldn't save the download (${errorMessage(error)})`);
        return;
      }
      running.written += chunk.byteLength;
      this.native.hostProgress(id, running.written, total > 0 ? total : limit);
    });
    running.request.on("dataEnd", () => {
      if (running.done) {
        return;
      }
      this.closeDownload(id, running);
      this.finish(id, 1, `${running.path}\t${running.written}`);
    });
    running.request.requestInStream(
      url,
      {
        method: http.RequestMethod.GET,
        header: { "User-Agent": USER_AGENT, "Range": `bytes=${start}-` },
        connectTimeout: 20000,
        readTimeout: 60000,
        maxLimit: limit,
      },
      (error: BusinessError, code: number) => {
        if (running.done) {
          return;
        }
        if (error) {
          this.stopDownload(id, running, 0, `the download stopped (${error.message})`);
          return;
        }
        if (code !== 200 && code !== 206) {
          this.stopDownload(id, running, 0, `the release server answered HTTP ${code}`);
        }
      },
    );
  }

  private stopDownload(id: number, running: RunningDownload, status: number, reason: string): void {
    if (running.done) {
      return;
    }
    running.done = true;
    try {
      running.request.destroy();
    } catch (error) {
      console.warn(`harbor: couldn't stop the download: ${errorMessage(error)}`);
    }
    this.closeDownload(id, running);
    if (status === 3) {
      this.finish(id, status, `${running.written}`);
      return;
    }
    if (status === 2) {
      try {
        fs.unlinkSync(running.path);
      } catch (error) {
        console.warn(`harbor: couldn't remove the cancelled download: ${errorMessage(error)}`);
      }
      this.finish(id, status, `${running.written}`);
      return;
    }
    try {
      fs.unlinkSync(running.path);
    } catch (error) {
      console.warn(`harbor: couldn't remove the failed download: ${errorMessage(error)}`);
    }
    this.finish(id, 0, reason);
  }

  private closeDownload(id: number, running: RunningDownload): void {
    if (this.downloads.get(id) === running) {
      this.downloads.delete(id);
    }
    try {
      fs.closeSync(running.file);
    } catch (error) {
      console.warn(`harbor: couldn't close the download: ${errorMessage(error)}`);
    }
  }

  // ---- installing ----------------------------------------------------------------------

  private stage(id: number, source: string, name: string): void {
    this.stageAsync(id, source, name).catch((error: Error) => {
      this.finish(id, 0, errorMessage(error));
    });
  }

  private async stageAsync(id: number, source: string, name: string): Promise<void> {
    if (!isPlainHapName(name)) {
      this.finish(id, 0, "the release names a file the launcher will not write");
      return;
    }
    const dir: string = await this.ensureAppDownloadDir();
    ensureDir(dir);
    const destination: string = `${dir}/${name}`;
    if (source === destination) {
      this.finish(id, 1, destination);
      return;
    }
    unlinkQuiet(destination);
    try {
      fs.renameSync(source, destination);
    } catch (_error) {
      fs.copyFileSync(source, destination);
      unlinkQuiet(source);
    }
    this.finish(id, 1, destination);
  }

  private install(id: number, path: string, bundle: string): void {
    console.info(`harbor: signing and installing ${bundle}`);
    this.performSignedInstall(id, path, bundle).catch((error: Error) => {
      console.warn(`harbor: install ${bundle} failed: ${error.message}`);
      this.finish(id, 0, error.message);
    });
  }

  private async performSignedInstall(id: number, path: string, _bundle: string): Promise<void> {
    let outcome: InstallAttemptOutcome = await this.signStageAndBmInstall(path, false);
    if (outcome.effectiveExit !== 0 && outcome.usedCache && isSignatureError(outcome.output)) {
      console.info(`harbor: cached profile rejected for ${outcome.bundleName}, renewing`);
      this.signer.invalidateProfile(outcome.bundleName);
      outcome = await this.signStageAndBmInstall(path, true);
    }
    this.finish(id, 1, `bm\t${outcome.effectiveExit}\t${outcome.output}`);
  }

  private async signStageAndBmInstall(
    unsignedPath: string,
    forceRenewProfile: boolean,
  ): Promise<InstallAttemptOutcome> {
    const dir: string = await this.ensureAppDownloadDir();
    const res: SignedHapResult = await this.signer.prepareSignedHap(unsignedPath, forceRenewProfile, dir);
    try {
      console.info(`harbor: running bm install -r -p ${res.signedPath}`);
      const bmRes: BmOutcome = await this.runBmAsync(1, res.signedPath);
      return {
        effectiveExit: bmRes.effectiveExit,
        output: bmRes.output,
        bundleName: res.bundleName,
        usedCache: res.usedCache,
      };
    } finally {
      unlinkQuiet(res.signedPath);
    }
  }

  private uninstall(id: number, bundle: string): void {
    this.runBmAsync(2, bundle)
      .then((res: BmOutcome) => this.finish(id, 1, `bm\t${res.effectiveExit}\t${res.output}`))
      .catch((error: Error) => this.finish(id, 0, error.message));
  }

  private query(id: number, bundle: string): void {
    this.queryInstalledCraftApps()
      .then((versions: Record<string, string>) => this.finish(id, 1, versions[bundle] ?? ""))
      .catch((error: Error) => {
        console.info(`harbor: couldn't query ${bundle}: ${error.message}`);
        this.finish(id, 1, "");
      });
  }

  private installed(id: number, bundles: string[]): void {
    this.queryInstalledCraftApps()
      .then((versions: Record<string, string>) => this.finishInstalled(id, bundles, versions))
      .catch((error: Error) => {
        console.info(`harbor: installed query failed: ${error.message}`);
        this.finishInstalled(id, bundles, {});
      });
  }

  private queryInstalledCraftApps(): Promise<Record<string, string>> {
    const flags: number = bundleManager.AbilityFlag.GET_ABILITY_INFO_WITH_METADATA;
    return bundleManager
      .getAbilityInfo(CRAFT_APPS_URI, flags)
      .then((abilities: bundleManager.AbilityInfo[]) => {
        const versions: Record<string, string> = {};
        for (let i = 0; i < abilities.length; i++) {
          const item: bundleManager.AbilityInfo = abilities[i];
          let ver: string = "";
          if (item.metadata !== undefined) {
            for (let j = 0; j < item.metadata.length; j++) {
              if (item.metadata[j].name === "harbor.version") {
                ver = item.metadata[j].value;
                break;
              }
            }
          }
          if (item.bundleName.length > 0 && ver.length > 0) {
            versions[item.bundleName] = ver;
            if (item.name.length > 0) {
              this.installedAbilities.set(item.bundleName, item.name);
            }
          }
        }
        return versions;
      })
      .catch((error: BusinessError): Record<string, string> => {
        // 17700003 = no installed bundle declares the harbor-craft://apps skill yet.
        const empty: Record<string, string> = {};
        if (error.code === 17700003) {
          return empty;
        }
        console.warn(`harbor: getAbilityInfo failed (${error.code}): ${error.message}`);
        return empty;
      });
  }

  private finishInstalled(id: number, bundles: string[], found: Record<string, string>): void {
    const lines: string[] = [];
    for (let i = 0; i < bundles.length; i++) {
      const version: string | undefined = found[bundles[i]];
      if (version !== undefined && version.length > 0) {
        lines.push(`${bundles[i]}\t${version}`);
      }
    }
    this.finish(id, 1, lines.join("\n"));
  }

  private launch(id: number, bundle: string): void {
    const abilityName: string = this.installedAbilities.get(bundle) ?? "EntryAbility";
    const want: Want = { bundleName: bundle, abilityName };
    this.context
      .startAbility(want)
      .then(() => this.finish(id, 1, ""))
      .catch((error: Error) => this.finish(id, 0, `couldn't open it (${error.message})`));
  }

  private open(id: number, path: string): void {
    this.openAsync(id, path).catch((error: Error) => {
      this.finish(id, 0, `couldn't show it (${errorMessage(error)})`);
    });
  }

  private async openAsync(id: number, path: string): Promise<void> {
    let target: string = path;
    if (target.length === 0) {
      target = await this.ensureAppDownloadDir();
    }
    const want: Want = {
      action: "ohos.want.action.viewData",
      uri: docsUriForPath(target),
      type: "general.directory",
    };
    await this.context.startAbility(want);
    this.finish(id, 1, "");
  }

  // ---- package manager -----------------------------------------------------------------

  private runBmAsync(action: number, argument: string): Promise<BmOutcome> {
    return new Promise<BmOutcome>((resolve) => {
      const run: BmRun = { action, argument, started: false, resolve };
      if (this.bm !== undefined) {
        this.bmQueue.push(run);
        return;
      }
      this.bm = run;
      this.runBm();
    });
  }

  private runBm(): void {
    const run = this.bm;
    if (run === undefined || run.started) {
      return;
    }
    if (this.native.bmStart(run.action, run.argument) === 1) {
      run.started = true;
    }
  }

  private pollBm(): void {
    const run = this.bm;
    if (run === undefined || !run.started) {
      return;
    }
    const text: string = this.native.bmPoll();
    if (text.length === 0) {
      return;
    }
    this.bm = undefined;
    const newline: number = text.indexOf("\n");
    const head: string = newline < 0 ? text : text.substring(0, newline);
    const output: string = newline < 0 ? "" : text.substring(newline + 1);
    const code: number = Number.parseInt(head.replace("done:", ""), 10);
    const exit: number = Number.isNaN(code) ? -1 : code;
    const lower: string = output.toLowerCase();
    // HarmonyOS's `/system/bin/bm` returns process exit code 0 even on errors such as
    // `error: failed to execute your command.`, so verify its text output as well.
    const succeeded: boolean =
      exit === 0 &&
      !lower.includes("error:") &&
      (run.action === 1
        ? lower.includes("install bundle successfully")
        : run.action === 2
          ? lower.includes("uninstall bundle successfully")
          : true);
    const effectiveExit: number = succeeded ? 0 : (exit === 0 ? 1 : exit);
    console.info(`harbor: bm ${run.action} exited ${exit} (effective=${effectiveExit}): ${output.substring(0, Math.min(160, output.length)).replace(/\n/g, "|")}`);
    run.resolve({ effectiveExit, output });
    const next: BmRun | undefined = this.bmQueue.shift();
    if (next !== undefined) {
      this.bm = next;
      this.runBm();
    }
  }

  // ---- helpers -------------------------------------------------------------------------

  private finish(id: number, status: number, text: string): void {
    if (status === 0) {
      console.warn(`harbor: request ${id} failed: ${text}`);
    }
    this.native.hostResult(id, status, text);
  }
}

interface InstallAttemptOutcome {
  effectiveExit: number;
  output: string;
  bundleName: string;
  usedCache: boolean;
}

function isSignatureError(output: string): boolean {
  return /签名|证书|[Pp]rofile|[Pp]rovision|[Ss]ignature|[Cc]ertificate|9568320|9568393|9568448/.test(output);
}

function unlinkQuiet(path: string): void {
  try {
    fs.unlinkSync(path);
  } catch (_) {}
}

function docsUriForPath(path: string): string {
  if (path.startsWith("/storage/")) {
    return `file://docs${path}`;
  }
  return fileUri.getUriFromPath(path);
}

function errorMessage(error: Object): string {
  if (error instanceof Error) {
    return error.message;
  }
  return `${error}`;
}

function urlFileName(url: string): string {
  const noFrag: string = url.split("#")[0];
  const noQuery: string = noFrag.split("?")[0];
  const slash: number = noQuery.lastIndexOf("/");
  return slash >= 0 ? noQuery.substring(slash + 1) : noQuery;
}

function isPlainHapName(name: string): boolean {
  if (!name.endsWith(".hap") || name.length > 120) {
    return false;
  }
  for (let i = 0; i < name.length; i++) {
    const c: string = name.charAt(i);
    const ok: boolean =
      (c >= "a" && c <= "z") || (c >= "A" && c <= "Z") || (c >= "0" && c <= "9") || c === "." || c === "-" || c === "+" || c === "_";
    if (!ok) {
      return false;
    }
  }
  return !name.startsWith(".");
}

function isLocalTestUrl(url: string): boolean {
  return /^http:\/\/(127\.0\.0\.1|localhost|10\.0\.2\.2)(:|\/)/.test(url);
}

function ensureDir(path: string): void {
  try {
    if (fs.accessSync(path)) {
      return;
    }
  } catch (_error) {
    // It isn't there yet; create it below.
  }
  fs.mkdirSync(path, true);
}

function safeKey(key: string, fallback: number): string {
  if (key.length === 0 || key.length > 64) {
    return `${fallback}`;
  }
  for (let i = 0; i < key.length; i++) {
    const c: string = key.charAt(i);
    if (!((c >= "a" && c <= "z") || (c >= "0" && c <= "9") || c === "-" || c === "_")) {
      return `${fallback}`;
    }
  }
  return key;
}
