# hp-m1136-airprint

专为 **HP LaserJet Pro M1136 / M1136P MFP** 编写的纯用户态 **Rust IPP Everywhere / AirPrint** 打印桥接程序。

**核心特点：**
- **零改动 macOS 系统配置**：无需关闭 SIP、无需内核扩展、不写 `/usr/libexec/cups`。
- **零外部运行库依赖**：静态链接 JBIG-KIT，编译产物为单一二进制文件。
- **离线可验证**：支持 `FileDumpTransport` 落盘测试、`inspect` 抓包解码器与 `encode` PBM 转码。

## 常用命令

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

## macOS 无侵入部署参考

编译完成后将二进制放到 `~/.local/bin/m1136-airprint`，如需登录自启，仅需在用户目录创建 `~/Library/LaunchAgents/com.local.m1136.plist`：

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>com.local.m1136</string>
  <key>ProgramArguments</key><array>
    <string>/Users/你的用户名/.local/bin/m1136-airprint</string>
    <string>serve</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
</dict></plist>
```

随后在 **系统设置 → 打印机与扫描仪 → 添加打印机** 中选择出现的 `HP-LaserJet-M1136-Rust`（AirPrint / IPP Everywhere）即可零驱动使用。

详见 [docs/DESIGN.md](docs/DESIGN.md)、[docs/CAPTURE_GUIDE.md](docs/CAPTURE_GUIDE.md) 与 [docs/MACOS_GUIDE.md](docs/MACOS_GUIDE.md)。

## 声明与许可证

- 本项目为非官方开源互操作性工具，与 HP Inc. 无任何隶属或背书关系；`HP` 与 `LaserJet` 为惠普公司注册商标。
- 本项目静态链接了 Markus Kuhn 的 **JBIG-KIT 2.1**（GPL），因此整体采用 **`GPL-2.0-or-later`** 许可发布。
