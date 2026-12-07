# Harbor TODO

## 共享壳层（`ports/shell`）

- [ ] **鸿蒙原生多窗口（次级子窗口）**
  - 当前状态：单 `XComponent` / 单 `OHNativeWindow` 模型；`eframe-ohos-host` 已显式启用 `set_embed_viewports(true)`，让各应用次级窗口（如 PhotoCraft 首选项、RAW 显影、消失点，MailCraft 独立撰写窗等）回退到各自内置的应用内浮层，避免重复绑定 surface 导致卡死。
  - 目标：通过 ArkTS `windowStage.createSubWindow` + 独立 `XComponent` + 扩展 `winit-ohos` 多 `WindowId`/surface 路由，支持真正的跨窗口拖拽、独立工具浮窗与多文档窗口。
- [ ] **Vulkan 渲染后端（`VK_OHOS_surface`）**
  - 当前状态：纯 2D UI 应用走 `eframe::Renderer::Glow`（OpenGL ES 3.x）；PhotoCraft 走 `eframe::Renderer::Wgpu` 的 `Backends::GL`，因为 `wgpu-hal 30.0.2` 仅在 EGL/GLES 路径实现了 `RawWindowHandle::OhosNdk`，其 Vulkan `create_surface()` 尚未接入 `VK_OHOS_surface`（`vkCreateSurfaceOHOS`）。
  - 目标：在 `ports/shell/deps/patches/` 中为 `wgpu-hal` 补齐 `VK_OHOS_surface` 扩展与 `OhosNdk` surface 创建，将 PhotoCraft 及其他 `wgpu` 创意应用切为 `Backends::VULKAN | Backends::GL`（优先 Vulkan，自动回退 GLES）。
- [x] **共享壳层全套件验证**
  - 已完成 16 个主力 Craft 应用（AniCraft / CADCraft / DeckCraft / DesignCraft / EffectCraft / FigCraft / FilmCraft / GridCraft / LightCraft / MailCraft / MaterialCraft / PDFCraft / PhotoCraft / TextureCraft / VectorCraft / WordCraft）在 `MOR-M1` 的适配、arm64 编译、HDAssistant 安装与启动截图核验；统一为 `ports/<app>/` + `ports/shell/scripts/build-port.ps1` 结构。

## Craft Launcher & CI/CD

- [x] **Craft Launcher 接入共享壳层 & 回归原名/图标**
  - `ports/craft-launcher/` 已切换至 `ports/shell/`（`eframe-ohos-host` + `ShellHost.ets` + `HostWorker` NAPI 桥接），恢复桌面名称 **Craft Launcher**（`ai.storyteller.craftlauncher`）与上游应用图标，并将更新源指向 `harbor-harmony-craft/harbor` Release feed。
- [x] **纯云端分应用 GitHub Actions 打包流水线**
  - 新增 `.github/workflows/build-haps.yml` 与 Linux 构建脚本 `ports/shell/scripts/{prepare-deps.sh,build-port.sh}`，按变更或指定应用矩阵编译未签名 arm64 HAP 并增量刷新 `harbor-feed.json`。
- [ ] **免手动签名安装未签名 HAP**（详见 [docs/installer.md](docs/installer.md)）
  - 补齐内置 AGC 调试签名 / `harbor-sign` / `InstallerAbility` 流程，让 Launcher 能直接下载、签名并安装各 Craft 应用的未签名 HAP。
