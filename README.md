# hp-m1136-airprint

专为 **HP LaserJet Pro M1136 / M1136P MFP** 编写的纯用户态 **Rust IPP Everywhere / AirPrint** 打印桥接程序。

**核心特点：**
- **零改动 macOS 系统配置**：无需关闭 SIP、无需内核扩展、不写 `/usr/libexec/cups`。
- **Seatbelt 沙箱隔离**：默认 `(deny default)`，仅放行本地回环 `127.0.0.1:8631` 与目标打印机 USB 接口（已通过 ARM64 Mac + Word + HP M1136 真机实测）。
- **零外部运行库依赖**：静态链接 JBIG-KIT，编译产物为单一二进制文件。
- **离线可验证**：支持 `FileDumpTransport` 落盘测试、`inspect` 抓包解码器与 `encode` PBM 转码。

## 快速安装（macOS）

### 方式一：下载安装包版（推荐，无需安装 Rust）

1. 打开 [Releases 最新版本](https://github.com/Void-Wisdom-master/hp-m1136-airprint/releases/latest)，按 Mac 芯片下载对应压缩包：
   - **Apple Silicon（M1 / M2 / M3 / M4 / M5）**：`hp-m1136-macos-arm64-apple-silicon.zip`
   - **Intel Mac**：`hp-m1136-macos-x86_64-intel.zip`
2. 解压后进入目录，运行安装（旧版升级直接覆盖重跑即可）：
   ```bash
   chmod +x macos/m1136.sh prebuilt/m1136-airprint
   ./macos/m1136.sh install
   ```
3. 打开「系统设置 → 打印机与扫描仪」，**先删除旧的 USB M1136 打印机队列**，再添加本地 IPP 打印机：
   ```bash
   sudo lpadmin -p HP-LaserJet-M1136 -E -v ipp://127.0.0.1:8631/ipp/print -m everywhere
   ```
   完成后即可在 Word / WPS / 浏览器里直接 **`⌘ + P`** 打印。

> 若首次运行遇到 macOS Gatekeeper 拦截提示，请在「系统设置 → 隐私与安全性」中点击允许。

### 方式二：下载源码版（需本机已装 Rust）

```bash
git clone https://github.com/Void-Wisdom-master/hp-m1136-airprint.git
cd hp-m1136-airprint
./macos/m1136.sh install
```

随后同样删除系统设置中旧的 USB M1136 队列，并执行：

```bash
sudo lpadmin -p HP-LaserJet-M1136 -E -v ipp://127.0.0.1:8631/ipp/print -m everywhere
```

### 方式三：让任意 AI Agent 自动安装配置

**复制这条指令给任意 AI Agent 软件（如 Antigravity / Claude Code / Codex / Cursor）：**

```text
请帮我在当前这台 Mac 上安装并配置 hp-m1136-airprint（https://github.com/Void-Wisdom-master/hp-m1136-airprint），按以下步骤安全执行：
1. 先用 `uname -m` 检测芯片架构，从 https://github.com/Void-Wisdom-master/hp-m1136-airprint/releases/latest 下载对应的预编译包（arm64 下载 hp-m1136-macos-arm64-apple-silicon.zip，x86_64 下载 hp-m1136-macos-x86_64-intel.zip）；若无法下载预编译包，则改用 `git clone` 下载源码版。
2. 解压或进入项目目录后，以普通用户身份运行 `./macos/m1136.sh install`（严禁使用 `sudo` 运行安装脚本，不要关闭 SIP，不要修改 `/usr/libexec/cups` 或任何系统文件）。
3. 运行 `./macos/m1136.sh status` 确认后台沙箱服务正常运行并监听 `127.0.0.1:8631`。
4. 提醒我先在「系统设置 → 打印机与扫描仪」中删除旧的原生 USB M1136 队列，经我确认后再执行 `sudo lpadmin -p HP-LaserJet-M1136 -E -v ipp://127.0.0.1:8631/ipp/print -m everywhere` 添加打印机。
5. 如果遇到 macOS Gatekeeper 弹窗，请指导我在「系统设置 → 隐私与安全性」中手动允许，不要尝试绕过系统安全机制；如果报错，请把 `./macos/m1136.sh status` 和日志尾部贴出来帮我排查。
```

## 日常管理与文档

```bash
./macos/m1136.sh install       # 安装或更新后台沙箱服务
./macos/m1136.sh test-offline  # 离线回环自检（不触碰物理打印机）
./macos/m1136.sh status        # 查看服务运行状态与日志路径
./macos/m1136.sh uninstall     # 一键干净卸载
```

详见 [docs/MACOS_GUIDE.md](docs/MACOS_GUIDE.md)（含队列「已暂停」恢复、USB 排查与手动双面打印说明）、[docs/DESIGN.md](docs/DESIGN.md) 与 [docs/CAPTURE_GUIDE.md](docs/CAPTURE_GUIDE.md)。

## 开发者常用命令

```bash
# 编译与测试（无 USB 依赖，适合 WSL/离线开发）
cargo test --workspace

# 启用 USB 真机传输（macOS / Windows / 装有 libudev 的 Linux）
cargo build --release --features usb

# 解析抓包或 .zjs 文件
cargo run -- inspect sample.bin

# 将 PBM 单色位图编码为 M1136 ZjStream
cargo run -- encode test.pbm -o test.zjs

# 启动安全离线模式 IPP 服务器（默认仅监听 127.0.0.1:8631）
cargo run -- serve --dump-dir ./out-jobs --no-mdns
```

## 贡献者

感谢以下贡献者的代码、文档与真机实测反馈：

- [@githoldder](https://github.com/githoldder)（KDcl）— Seatbelt 沙箱配置修复、600 DPI A4 灰度页上限与错误日志修复、精确匹配 `03f0:042a` USB PID 及 macOS ARM64 真机实测（[#1](https://github.com/Void-Wisdom-master/hp-m1136-airprint/issues/1)、[#2](https://github.com/Void-Wisdom-master/hp-m1136-airprint/pull/2)）
- [@Guihua-ISTP](https://github.com/Guihua-ISTP)（yunjie Peng）— Apple Silicon（M5）/ macOS 27.2.1 真机实测、常见问题排查文档与 `macos/m1136.sh` 可执行权限修复（[#3](https://github.com/Void-Wisdom-master/hp-m1136-airprint/pull/3)）

## 声明与许可证

- 本项目为非官方开源互操作性工具，与 HP Inc. 无任何隶属或背书关系；`HP` 与 `LaserJet` 为惠普公司注册商标。
- 本项目静态链接了 Markus Kuhn 的 **JBIG-KIT 2.1**（GPL），因此整体采用 **`GPL-2.0-or-later`** 许可发布。
