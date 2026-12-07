// Built-in Huawei Developer (AGC) OAuth login, debug certificate / Profile management,
// and pure-Rust HAP v3 signing via NAPI (`harbor-sign`).

import { common, Want } from "@kit.AbilityKit";
import { cryptoFramework } from "@kit.CryptoArchitectureKit";
import { fileIo as fs } from "@kit.CoreFileKit";
import { http } from "@kit.NetworkKit";

export interface SignerNative {
  signHapStart: (inPath: string, outPath: string, keyPath: string, certPath: string, profilePath: string) => number;
  signHapPoll: () => string;
  signGenerateKeyCsr: (keyPath: string, csrPath: string, subject: string) => string;
  signInspectProfile: (profilePath: string) => string;
  hapExtractMeta: (hapPath: string) => string;
  oauthListenStart: (startPort: number, expectedState: string) => number;
  oauthListenPoll: () => string;
  oauthListenStop: () => void;
}

export interface DevEcoSession {
  userId: string;
  nickName: string;
  teamId: string;
  accessToken: string;
  jwtToken: string;
}

interface CertRecord {
  certId: string;
  certName: string;
  createdAt: number;
}

interface ProfileRecord {
  bundleName: string;
  certId: string;
  acl: string[];
  createdAt: number;
}

interface AgcDevice {
  id: string;
  deviceName: string;
  udid: string;
}

interface AgcCert {
  id: string;
  certName: string;
  certObjectId: string;
}

interface RetHeader {
  code?: string | number;
  msg?: string;
}

interface DeviceListResponse {
  ret?: RetHeader;
  list?: AgcDevice[];
}

interface AddCertResponse {
  ret?: RetHeader;
  harmonyCert?: AgcCert;
}

interface CreateProvisionResponse {
  ret?: RetHeader;
  provisionFileUrl?: string;
}

interface ReapplyUrlInfo {
  newUrl?: string;
}

interface ReapplyResponse {
  ret?: RetHeader;
  urlsInfo?: ReapplyUrlInfo[];
}

interface GenericRetResponse {
  ret?: RetHeader;
}

interface DeleteCertBody {
  certIds: string[];
}

interface CreateProvisionBody {
  provisionName: string;
  aclPermissionList: string[];
  deviceList: string[];
  certList: string[];
  packageName: string;
}

interface JwtCheckUserInfo {
  userId?: string;
  accessToken?: string;
  nickName?: string;
}

interface JwtCheckResponse {
  status?: boolean;
  userInfo?: JwtCheckUserInfo;
}

interface HapMetaResult {
  ok: boolean;
  bundleName: string;
  versionName: string;
  permissions: string[];
  acl: string[];
  error: string;
}

interface InspectProfileResult {
  ok: boolean;
  profileType: string;
  bundleName: string;
  appIdentifier: string;
  allowedAcls: string[];
  deviceIds: string[];
  notBefore?: number;
  notAfter?: number;
  error: string;
}

interface SigningMaterial {
  keyPath: string;
  certPath: string;
  profilePath: string;
  certId: string;
}

export interface SignedHapResult {
  signedPath: string;
  bundleName: string;
  usedCache: boolean;
}

const AUTH_BASE = "https://cn.devecostudio.huawei.com";
const AGC_BASE = "https://connect-api.cloud.huawei.com";
const USER_AGENT = "Dart/3.7 (dart:io)";
const APP_ID = "1007";
const CLIENT_VERSION = "0.0.0";
const SUBJECT_DN = "C=CN,O=Harbor,OU=Debug,CN=Craft Launcher";
const CERT_TYPE_DEBUG = 1;
const LOGIN_START_PORT = 3904;

export class AgcSigner {
  private readonly context: common.UIAbilityContext;
  private readonly native: SignerNative;
  private readonly rootDir: string;

  constructor(context: common.UIAbilityContext, native: SignerNative) {
    this.context = context;
    this.native = native;
    this.rootDir = `${context.filesDir}/harbor-signing`;
  }

  /** Signs `unsignedPath` for the active account + registered devices. */
  async prepareSignedHap(unsignedPath: string, forceRenewProfile: boolean, outDir?: string): Promise<SignedHapResult> {
    const rawMeta: string = this.native.hapExtractMeta(unsignedPath);
    const meta: HapMetaResult = JSON.parse(rawMeta) as HapMetaResult;
    if (!meta.ok || meta.bundleName.length === 0) {
      throw new Error(`无法解析安装包信息：${meta.error}`);
    }
    console.info(`harbor: parsed HAP meta bundle=${meta.bundleName} acl=${meta.acl.length}`);

    let usedCache: boolean = false;
    let material: SigningMaterial | undefined = forceRenewProfile
      ? undefined
      : this.cachedMaterial(meta.bundleName, meta.acl);

    if (material !== undefined) {
      usedCache = true;
      console.info(`harbor: reusing cached signing material for ${meta.bundleName}`);
    } else {
      console.info(`harbor: ensuring AGC session for ${meta.bundleName}`);
      const session: DevEcoSession = await this.ensureSession();
      console.info(`harbor: ensuring signing material for ${meta.bundleName}`);
      material = await this.ensureMaterial(session, meta.bundleName, meta.acl);
    }

    const signedDir: string = outDir && outDir.length > 0 ? outDir : `${this.context.cacheDir}/harbor`;
    ensureDir(signedDir);
    const signedPath: string = `${signedDir}/signed_install.hap`;
    removeFile(signedPath);
    console.info(`harbor: signing HAP to ${signedPath}`);
    await this.runSignAsync(unsignedPath, signedPath, material);
    console.info(`harbor: finished signing HAP for ${meta.bundleName}`);
    return {
      signedPath,
      bundleName: meta.bundleName,
      usedCache,
    };
  }

  invalidateProfile(bundleName: string): void {
    const session: DevEcoSession | undefined = this.readSession();
    if (session === undefined) {
      return;
    }
    const dir: string = `${this.rootDir}/${session.userId}/profiles`;
    removeFile(`${dir}/${bundleName}.json`);
    removeFile(`${dir}/${bundleName}.p7b`);
  }

  // ---- session & OAuth ------------------------------------------------------------------

  private sessionPath(): string {
    return `${this.rootDir}/session.json`;
  }

  private readSession(): DevEcoSession | undefined {
    return readJson<DevEcoSession>(this.sessionPath());
  }

  private saveSession(session: DevEcoSession): void {
    ensureDir(this.rootDir);
    writeJson(this.sessionPath(), session);
  }

  private async ensureSession(): Promise<DevEcoSession> {
    const saved: DevEcoSession | undefined = this.readSession();
    if (saved !== undefined) {
      if (await this.isSessionValid(saved)) {
        return saved;
      }
      if (saved.jwtToken.length > 0) {
        try {
          const refreshed: DevEcoSession = await this.exchangeJwt(saved.jwtToken, true);
          if (await this.isSessionValid(refreshed)) {
            this.saveSession(refreshed);
            return refreshed;
          }
        } catch (err) {
          console.info(`harbor: JWT refresh failed: ${errMessage(err)}`);
        }
      }
    }
    const fresh: DevEcoSession = await this.browserLogin();
    this.saveSession(fresh);
    return fresh;
  }

  private async isSessionValid(session: DevEcoSession): Promise<boolean> {
    try {
      await this.listDevices(session);
      return true;
    } catch (_err) {
      return false;
    }
  }

  private async browserLogin(): Promise<DevEcoSession> {
    const code: string = randomHex(16);
    const port: number = this.native.oauthListenStart(LOGIN_START_PORT, code);
    if (port <= 0) {
      throw new Error("无法启动本地登录回调服务");
    }
    const loginUrl: string =
      `${AUTH_BASE}/console/DevEcoIDE/apply?port=${port}&appid=${APP_ID}&code=${code}`;
    console.info(`harbor: opening Huawei developer login (${port})`);
    try {
      await this.context.openLink(loginUrl, { appLinkingOnly: false });
    } catch (openLinkErr) {
      console.warn(`harbor: openLink failed (${errMessage(openLinkErr)}), falling back to startAbility`);
      try {
        const want: Want = {
          action: "ohos.want.action.viewData",
          entities: ["entity.system.browsable"],
          uri: loginUrl,
        };
        await this.context.startAbility(want);
      } catch (abilityErr) {
        this.native.oauthListenStop();
        throw new Error(`无法打开浏览器进行华为账号登录：${errMessage(abilityErr)}`);
      }
    }

    const tempToken: string = await new Promise<string>((resolve, reject) => {
      const deadline: number = Date.now() + 305000;
      const timer: number = setInterval(() => {
        const res: string = this.native.oauthListenPoll();
        if (res.startsWith("ok:")) {
          clearInterval(timer);
          resolve(res.substring(3));
          return;
        }
        if (res.startsWith("err:")) {
          clearInterval(timer);
          reject(new Error(res.substring(4)));
          return;
        }
        if (Date.now() >= deadline) {
          clearInterval(timer);
          this.native.oauthListenStop();
          reject(new Error("华为账号登录超时，请重试"));
        }
      }, 200);
    });

    const jwtUrl: string =
      `${AUTH_BASE}/authrouter/auth/api/temptoken/check?site=CN&tempToken=${encodeURIComponent(tempToken)}&appid=${APP_ID}&version=${CLIENT_VERSION}`;
    const jwt: string = (await httpText(jwtUrl, http.RequestMethod.GET, {
      "User-Agent": USER_AGENT,
      "Content-Type": "application/json; charset=utf-8",
    }, "")).trim();
    if (jwt.length === 0 || jwt.includes("\n") || jwt.includes("\r")) {
      throw new Error("登录换取凭证失败");
    }
    return this.exchangeJwt(jwt, false);
  }

  private async exchangeJwt(jwt: string, refresh: boolean): Promise<DevEcoSession> {
    const raw: string = await httpText(
      `${AUTH_BASE}/authrouter/auth/api/jwToken/check`,
      http.RequestMethod.GET,
      {
        "User-Agent": USER_AGENT,
        "Content-Type": "application/json; charset=utf-8",
        "jwttoken": jwt,
        "refresh": refresh ? "true" : "false",
      },
      "",
    );
    const parsed: JwtCheckResponse = JSON.parse(raw) as JwtCheckResponse;
    const info: JwtCheckUserInfo | undefined = parsed.userInfo;
    if (parsed.status !== true || info === undefined || !info.userId || !info.accessToken) {
      throw new Error("账号凭证无效或已过期");
    }
    return {
      userId: info.userId,
      nickName: info.nickName && info.nickName.length > 0 ? info.nickName : info.userId,
      teamId: info.userId,
      accessToken: info.accessToken,
      jwtToken: jwt,
    };
  }

  // ---- cert, devices, profiles ----------------------------------------------------------

  private cachedMaterial(bundleName: string, acl: string[]): SigningMaterial | undefined {
    const session: DevEcoSession | undefined = this.readSession();
    if (session === undefined) {
      return undefined;
    }
    const dir: string = `${this.rootDir}/${session.userId}`;
    const cert: CertRecord | undefined = readJson<CertRecord>(`${dir}/cert.json`);
    const keyPath: string = `${dir}/key.pem`;
    const certPath: string = `${dir}/cert.cer`;
    const profilePath: string = `${dir}/profiles/${bundleName}.p7b`;
    const recPath: string = `${dir}/profiles/${bundleName}.json`;
    if (cert === undefined || !fileExists(keyPath) || !fileExists(certPath) || !fileExists(profilePath)) {
      return undefined;
    }
    const rec: ProfileRecord | undefined = readJson<ProfileRecord>(recPath);
    if (rec === undefined || rec.certId !== cert.certId) {
      return undefined;
    }
    const inspected: InspectProfileResult = JSON.parse(
      this.native.signInspectProfile(profilePath),
    ) as InspectProfileResult;
    if (!inspected.ok || inspected.bundleName !== bundleName) {
      return undefined;
    }
    for (let i = 0; i < acl.length; i++) {
      if (!inspected.allowedAcls.includes(acl[i])) {
        return undefined;
      }
    }
    const now: number = Date.now();
    if (inspected.notBefore !== undefined && inspected.notBefore * 1000 > now) {
      return undefined;
    }
    if (inspected.notAfter !== undefined && inspected.notAfter * 1000 <= now) {
      return undefined;
    }
    return { keyPath, certPath, profilePath, certId: cert.certId };
  }

  private async ensureMaterial(
    session: DevEcoSession,
    bundleName: string,
    acl: string[],
  ): Promise<SigningMaterial> {
    const userDir: string = `${this.rootDir}/${session.userId}`;
    ensureDir(`${userDir}/profiles`);

    let cert: CertRecord = await this.ensureCert(userDir, session, false);
    const devices: AgcDevice[] = await this.listDevices(session);
    if (devices.length === 0) {
      throw new Error("当前华为账号下尚未登记任何 HarmonyOS 设备，请先在 AppGallery Connect 添加本机 UDID");
    }
    const deviceIds: string[] = devices.map((d: AgcDevice) => d.id);
    const wantAcl: string[] = acl.slice().sort();

    let profileUrl: string;
    try {
      profileUrl = await this.createProvision(session, cert.certId, deviceIds, bundleName, wantAcl);
    } catch (err) {
      console.warn(`harbor: createProvision failed (${errMessage(err)}), renewing debug cert`);
      cert = await this.ensureCert(userDir, session, true);
      profileUrl = await this.createProvision(session, cert.certId, deviceIds, bundleName, wantAcl);
    }

    const profilePath: string = `${userDir}/profiles/${bundleName}.p7b`;
    await this.downloadObject(session, profileUrl, profilePath);
    const rec: ProfileRecord = {
      bundleName,
      certId: cert.certId,
      acl: wantAcl,
      createdAt: Date.now(),
    };
    writeJson(`${userDir}/profiles/${bundleName}.json`, rec);
    return {
      keyPath: `${userDir}/key.pem`,
      certPath: `${userDir}/cert.cer`,
      profilePath,
      certId: cert.certId,
    };
  }

  private async ensureCert(
    userDir: string,
    session: DevEcoSession,
    renew: boolean,
  ): Promise<CertRecord> {
    const recPath: string = `${userDir}/cert.json`;
    const keyPath: string = `${userDir}/key.pem`;
    const certPath: string = `${userDir}/cert.cer`;
    const saved: CertRecord | undefined = readJson<CertRecord>(recPath);
    if (!renew && saved !== undefined && fileExists(keyPath) && fileExists(certPath)) {
      return saved;
    }
    if (saved !== undefined && saved.certId.length > 0) {
      try {
        await this.deleteCert(session, saved.certId);
      } catch (_err) {
        // Cloud cert may already have been deleted.
      }
    }
    const csrPath: string = `${userDir}/cert.csr`;
    removeFile(keyPath);
    removeFile(certPath);
    const errMsg: string = this.native.signGenerateKeyCsr(keyPath, csrPath, SUBJECT_DN);
    if (errMsg.length > 0) {
      throw new Error(`生成本地签名密钥失败：${errMsg}`);
    }
    const csrPem: string = fs.readTextSync(csrPath);
    removeFile(csrPath);

    const certName: string = `harbor_${Date.now()}`;
    const body: string =
      `certType=${CERT_TYPE_DEBUG}&csr=${encodeURIComponent(csrPem)}&certName=${encodeURIComponent(certName)}`;
    const raw: string = await this.agcCall(
      session,
      http.RequestMethod.POST,
      "/api/cps/harmony-cert-manage/v1/cert/add",
      "application/x-www-form-urlencoded; charset=UTF-8",
      body,
    );
    const parsed: AddCertResponse = JSON.parse(raw) as AddCertResponse;
    assertRetOk(parsed.ret, "申请调试证书", raw);
    const created: AgcCert | undefined = parsed.harmonyCert;
    if (created === undefined || !created.id || !created.certObjectId) {
      throw new Error("AGC 未返回调试证书信息");
    }
    await this.downloadObject(session, created.certObjectId, certPath);
    const rec: CertRecord = {
      certId: created.id,
      certName: created.certName,
      createdAt: Date.now(),
    };
    writeJson(recPath, rec);
    return rec;
  }

  private async listDevices(session: DevEcoSession): Promise<AgcDevice[]> {
    const raw: string = await this.agcCall(
      session,
      http.RequestMethod.GET,
      "/api/cps/device-manage/v1/device/list?start=1&pageSize=100&encodeFlag=0",
      "",
      "",
    );
    const parsed: DeviceListResponse = JSON.parse(raw) as DeviceListResponse;
    assertRetOk(parsed.ret, "查询设备列表", raw);
    return parsed.list ?? [];
  }

  private async deleteCert(session: DevEcoSession, certId: string): Promise<void> {
    const body: DeleteCertBody = { certIds: [certId] };
    const raw: string = await this.agcCall(
      session,
      http.RequestMethod.DELETE,
      "/api/cps/harmony-cert-manage/v1/cert/delete",
      "application/json",
      JSON.stringify(body),
    );
    const parsed: GenericRetResponse = JSON.parse(raw) as GenericRetResponse;
    assertRetOk(parsed.ret, "删除旧调试证书", raw);
  }

  private async createProvision(
    session: DevEcoSession,
    certId: string,
    deviceIds: string[],
    bundleName: string,
    acl: string[],
  ): Promise<string> {
    const provisionName: string = `harbor_${bundleName.replace(/\./g, "_")}_${Date.now()}`;
    const payload: CreateProvisionBody = {
      provisionName,
      aclPermissionList: acl,
      deviceList: deviceIds,
      certList: [certId],
      packageName: bundleName,
    };
    let bodyJson: string = JSON.stringify(payload);
    if (acl.includes("ohos.permission.ACCESS_DDK_DRIVERS")) {
      const capJson: string = `"app-services-capabilities":{"ohos.permission.ACCESS_DDK_DRIVERS":{"bundleNames":${JSON.stringify(bundleName)}}}`;
      bodyJson = `${bodyJson.substring(0, bodyJson.length - 1)},${capJson}}`;
    }
    const raw: string = await this.agcCall(
      session,
      http.RequestMethod.POST,
      "/api/cps/provision-manage/v1/ide/test/provision/add",
      "application/json",
      bodyJson,
    );
    const parsed: CreateProvisionResponse = JSON.parse(raw) as CreateProvisionResponse;
    assertRetOk(parsed.ret, "申请调试 Profile", raw);
    if (!parsed.provisionFileUrl) {
      throw new Error("AGC 未返回 Profile 下载地址");
    }
    return parsed.provisionFileUrl;
  }

  private async downloadObject(session: DevEcoSession, sourceUrl: string, outPath: string): Promise<void> {
    const raw: string = await this.agcCall(
      session,
      http.RequestMethod.POST,
      "/api/amis/app-manage/v1/objects/url/reapply",
      "application/x-www-form-urlencoded; charset=UTF-8",
      `sourceUrls=${encodeURIComponent(sourceUrl)}`,
    );
    const parsed: ReapplyResponse = JSON.parse(raw) as ReapplyResponse;
    assertRetOk(parsed.ret, "获取签名文件下载链接", raw);
    const newUrl: string | undefined =
      parsed.urlsInfo && parsed.urlsInfo.length > 0 ? parsed.urlsInfo[0].newUrl : undefined;
    if (!newUrl) {
      throw new Error("AGC 未返回有效的下载 URL");
    }
    const bytes: ArrayBuffer = await httpBinary(newUrl);
    const file = fs.openSync(outPath, fs.OpenMode.CREATE | fs.OpenMode.TRUNC | fs.OpenMode.WRITE_ONLY);
    try {
      fs.writeSync(file.fd, bytes);
    } finally {
      fs.closeSync(file);
    }
  }

  private async agcCall(
    session: DevEcoSession,
    method: http.RequestMethod,
    path: string,
    contentType: string,
    body: string,
  ): Promise<string> {
    const headers: Record<string, string> = {
      "user-agent": USER_AGENT,
      "uid": session.userId,
      "oauth2token": session.accessToken,
      "teamid": session.teamId,
    };
    if (contentType.length > 0) {
      headers["content-type"] = contentType;
    }
    return httpText(`${AGC_BASE}${path}`, method, headers, body);
  }

  private runSignAsync(inPath: string, outPath: string, material: SigningMaterial): Promise<void> {
    const rc: number = this.native.signHapStart(
      inPath,
      outPath,
      material.keyPath,
      material.certPath,
      material.profilePath,
    );
    if (rc !== 1) {
      return Promise.reject(new Error("签名任务正在进行或参数无效"));
    }
    return new Promise<void>((resolve, reject) => {
      const timer: number = setInterval(() => {
        const res: string = this.native.signHapPoll();
        if (res.length === 0) {
          return;
        }
        clearInterval(timer);
        if (res === "ok") {
          resolve();
        } else if (res.startsWith("err:")) {
          reject(new Error(`HAP 签名失败：${res.substring(4)}`));
        } else {
          reject(new Error(`HAP 签名异常：${res}`));
        }
      }, 100);
    });
  }
}

function assertRetOk(ret: RetHeader | undefined, what: string, raw: string): void {
  const codeStr: string = ret?.code !== undefined ? `${ret.code}` : "";
  if (codeStr === "0") {
    return;
  }
  const msg: string = ret?.msg ?? "";
  throw new Error(`${what}失败（retCode=${codeStr}, msg=${msg || raw.substring(0, 120)}）`);
}

function httpText(
  url: string,
  method: http.RequestMethod,
  headers: Record<string, string>,
  body: string,
): Promise<string> {
  const request = http.createHttp();
  const options: http.HttpRequestOptions = {
    method,
    header: headers,
    expectDataType: http.HttpDataType.STRING,
    connectTimeout: 20000,
    readTimeout: 30000,
  };
  if (body.length > 0) {
    options.extraData = body;
  }
  return request
    .request(url, options)
    .then((resp: http.HttpResponse) => {
      const code: number = resp.responseCode;
      const text: string = typeof resp.result === "string" ? (resp.result as string) : "";
      request.destroy();
      if (code !== 200) {
        throw new Error(`HTTP ${code}: ${text.substring(0, 160)}`);
      }
      return text;
    })
    .catch((err: Error) => {
      try {
        request.destroy();
      } catch (_) {}
      throw err;
    });
}

function httpBinary(url: string): Promise<ArrayBuffer> {
  const request = http.createHttp();
  return request
    .request(url, {
      method: http.RequestMethod.GET,
      expectDataType: http.HttpDataType.ARRAY_BUFFER,
      connectTimeout: 20000,
      readTimeout: 30000,
      maxLimit: 32 * 1024 * 1024,
    })
    .then((resp: http.HttpResponse) => {
      const code: number = resp.responseCode;
      const data = resp.result;
      request.destroy();
      if (code !== 200 || !(data instanceof ArrayBuffer) || data.byteLength === 0) {
        throw new Error(`下载失败 HTTP ${code}`);
      }
      return data;
    })
    .catch((err: Error) => {
      try {
        request.destroy();
      } catch (_) {}
      throw err;
    });
}

function randomHex(byteCount: number): string {
  const bytes: Uint8Array = cryptoFramework.createRandom().generateRandomSync(byteCount).data;
  const parts: string[] = [];
  for (let i = 0; i < bytes.length; i++) {
    parts.push(bytes[i].toString(16).padStart(2, "0"));
  }
  return parts.join("");
}

function ensureDir(path: string): void {
  try {
    if (fs.accessSync(path)) {
      return;
    }
  } catch (_) {}
  fs.mkdirSync(path, true);
}

function fileExists(path: string): boolean {
  try {
    return fs.accessSync(path);
  } catch (_) {
    return false;
  }
}

function removeFile(path: string): void {
  try {
    fs.unlinkSync(path);
  } catch (_) {}
}

function readJson<T>(path: string): T | undefined {
  try {
    const text: string = fs.readTextSync(path);
    return JSON.parse(text) as T;
  } catch (_) {
    return undefined;
  }
}

function writeJson(path: string, value: Object): void {
  const file = fs.openSync(path, fs.OpenMode.CREATE | fs.OpenMode.TRUNC | fs.OpenMode.WRITE_ONLY);
  try {
    fs.writeSync(file.fd, JSON.stringify(value));
  } finally {
    fs.closeSync(file);
  }
}

function errMessage(error: Object): string {
  if (error instanceof Error) {
    return error.message;
  }
  return `${error}`;
}
