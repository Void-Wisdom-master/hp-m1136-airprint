# macOS 无侵入部署与沙箱使用指南

本指南用于将 **HP LaserJet Pro M1136 / M1136P** 零改动接入 MacBook。完成后你在 **Word、WPS、PDF 预览、浏览器、微信** 里直接按 **`⌘ + P`** 打印，后台自动走最小权限沙箱静默运行，**无需关 SIP、无 kext、不碰系统目录、也无需手动开软件**。

---

## 一、 前置准备（只需一次）

确保 MacBook 已安装 Rust（`cargo`）：

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

把整个项目目录拷贝到 MacBook 上，打开终端进入项目根目录。

---

## 二、 先离线沙箱试跑（零风险，不插打印机）

```bash
chmod +x macos/m1136.sh
./macos/m1136.sh test-offline
```

浏览器打开 `http://127.0.0.1:8631/` 看到 `HP-LaserJet-M1136-Rust` 状态页即可按 `Ctrl + C` 停止。

---

## 三、 一键安装并启用后台静默打印

> **请勿使用 `sudo`**：脚本会主动拒绝 root 执行，所有文件仅安装在你的用户目录下。

```bash
./macos/m1136.sh install
```

脚本会自动完成：
1. 跑通全部 25+ 项 Rust 回归测试；
2. 编译 `--release --features usb` 单二进制文件；
3. 安装到 `~/.local/bin/m1136-airprint` 并配置 Seatbelt 沙箱（[m1136-usb.sb](../macos/m1136-usb.sb)）；
4. 注册用户级 `~/Library/LaunchAgents/com.local.m1136.plist` 开机自启（支持热插拔，启动时不必插着打印机）。

---

## 四、 在系统里添加打印机（针对 macOS Sequoia / Tahoe 优化）

> **重要提醒**：
> 1. 先检查 **系统设置 → 打印机与扫描仪**，如果里面有以前残留的原生 USB `M1136` 队列（无法正常打印的那个），**请先把它删掉**，避免苹果自带 `AppleUSBPrinter` 独占 USB 接口导致报 `-13` 错误。
> 2. 由于 macOS Sequoia / Tahoe 的 **本地网络隐私** 会静默拦截后台 `LaunchAgent` 的 mDNS 广播，本方案默认使用 **纯本机回环直连（`--no-mdns`）**，更稳且沙箱零外网权限！

任选一种添加方式（只做一次）：

- **图形界面添加**：打开 **系统设置 → 打印机与扫描仪 → 添加打印机** → 切换到 **「IP」标签页**：
  - 地址：`127.0.0.1:8631`
  - 协议：`互联网打印协议 - IPP`
  - 队列：`ipp/print`
  - 名称：`HP-LaserJet-M1136`
  - 使用：`AirPrint`（或 `通用 IPP Everywhere`）→ 点 **添加**。
- **或终端一行添加**：
  ```bash
  sudo lpadmin -p HP-LaserJet-M1136 -E -v ipp://127.0.0.1:8631/ipp/print -m everywhere
  ```

现在打开 **Word / WPS / 浏览器 / 预览**，直接 **`⌘ + P`** 即可打印！

*(提示：运行 `sandbox-exec` 时若终端打印 `WARNING: sandbox-exec is deprecated`，属 macOS 正常提示，内核级沙箱隔离依然完全生效。)*

---

## 五、 状态检查与零残留卸载

```bash
# 查看后台状态、端口是否仅监听 127.0.0.1:8631、USB 探测与日志
./macos/m1136.sh status

# 如需完全卸载（彻底删除二进制、沙箱配置、LaunchAgent 与日志，零残留）
./macos/m1136.sh uninstall
```

---

## 六、 沙箱权限排查（万一真机 USB 被拦截）

打开另一个终端查看沙箱拒绝日志：

```bash
log stream --predicate 'subsystem == "com.apple.sandbox"'
```

若发现被拒绝的 `iokit-user-client-class` 或 `mach-lookup`，按需精准补一条到 [m1136-usb.sb](../macos/m1136-usb.sb) 即可，切勿放宽 `(deny default)`。
