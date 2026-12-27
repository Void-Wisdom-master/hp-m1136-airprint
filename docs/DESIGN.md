# HP LaserJet Pro M1136P 用户态 Rust 驱动设计文档

## 1. 设计目标与安全红线

本项目为 **HP LaserJet Pro M1136 / M1136P MFP** 构建纯用户态的 **IPP Everywhere / AirPrint** 打印桥接程序（`m1136-airprint`），核心约束如下：

- **零 macOS 系统修改**：不关闭 SIP，不安装内核扩展（kext），不向 `/usr/libexec/cups` 或 `/Library/Printers` 写入任何文件。
- **零额外依赖（运行期）**：静态链接 JBIG-KIT C 源码，编译产物为单一原生可执行文件。
- **默认本机回环**：默认仅监听 `127.0.0.1:8631`，不向公网或未受信任局域网暴露。
- **离线优先、抓包对齐**：Phase 1 完成全部编解码、PWG-Raster 解析与 IPP 服务闭环；Phase 2 通过 Windows USBPcap 抓取真实 `sample.bin` 后，以 `M1136Profile` 微调精确字节流。

## 2. 模块架构

```text
macOS 打印对话框 (原生排版/中文字体渲染)
   │  IPP 2.0 Everywhere (localhost:8631/ipp/print)
   │  image/pwg-raster (RaS2, 600dpi, black_1 / sgray_8)
   ▼
crates/m1136-ipp       Axum HTTP/IPP 2.0 服务 + mDNS-SD (_ipp._tcp.local.) 广播
   │
   ▼
crates/m1136-protocol  PWG-Raster 解码 (Floyd-Steinberg 抖动) → 静态 JBIG-KIT 压缩 → PJL + ZjStream 编码
   │
   ▼
crates/m1136-usb       PrinterTransport 抽象
   ├── FileDumpTransport (安全离线落盘 *.zjs)
   └── UsbTransport      (feature = "usb", rusb 用户态 Bulk-OUT, macOS 底层走 IOKit)
```

## 3. 协议与关键实现细节

1. **PWG-Raster (`RaS2`) 解析**：
   - 解析 1796 字节标准页头（`HWResolution`、`Width`、`Height`、`BitsPerPixel`、`BytesPerLine`、`ColorSpace`）。
   - 完整实现 PWG 5102.4 PackBits 行重复与像素游程解压。
   - 支持 `black_1`（直接位拷贝）与 `sgray_8`（Floyd-Steinberg 误差扩散抖动）。
2. **JBIG1 压缩**：
   - 静态编译官方上游 JBIG-KIT（`jbig.c` + `jbig_ar.c`）与薄封装 `vendor/jbig_shim.c`。
   - 避免在 Rust 中手写 `struct jbg_enc_state` 内存布局，杜绝跨平台 ABI 风险。
   - 输出 20 字节 BIH 与按 65536 字节切片的 BID 数据块。
3. **ZjStream (`JZJZ` / `ZJZJ`) 帧结构**：
   - 通过 `M1136Profile` 集中配置字节序、DPI、纸张代码、PJL 报头/报尾、条带高度 `l0` 与行宽对齐。
   - 提供 `decode_stream` 解码器，可直接对真实抓包执行逐块核查。
