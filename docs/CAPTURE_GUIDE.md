# Windows USBPcap 抓包与 Smart Install 禁用指南

等你方便将 **HP LaserJet Pro M1136P** 连接到 Windows 电脑时，按以下 3 步获取“协议标准答案” `sample.bin`：

## 1. 永久禁用 HP Smart Install（只需做一次）

M1136 默认开启 Smart Install，插上后会先模拟一个虚拟光驱，导致 Linux / macOS 的用户态 USB 探测受干扰。

1. 在 Windows 上运行惠普官方 **HP Smart Install Utility**。
2. 选择你的 M1136，点击 **Disable（禁用）**。
3. 重新插拔打印机 USB 线，确认设备管理器中不再出现虚拟光驱。

## 2. 使用 Wireshark + USBPcap 抓取单页打印字节流

1. 安装 **Wireshark**（安装时勾选 **USBPcap**）。
2. 打开 Wireshark，只勾选 **M1136 所挂的那个 USBPcap 根集线器**开始抓包。
3. 过滤器输入：`usb.transfer_type == 0x03 && usb.endpoint_address.direction == 0`（仅看 Bulk-OUT 发送数据）。
4. 用惠普官方驱动打印 **1 页极简文本**（例如记事本写 `Hello M1136`）。
5. 停止抓包，选中包含打印数据的 Bulk-OUT 包，用 `tshark` 导出原始字节流：
   ```powershell
   tshark -r capture.pcapng -Y "usb.transfer_type == 0x03 && usb.endpoint_address.direction == 0 && usb.capdata" -T fields -e usb.capdata | python -c "import sys; open('sample.bin','wb').write(b''.join(bytes.fromhex(l.strip().replace(':','')) for l in sys.stdin if l.strip()))"
   ```

## 3. 用本项目工具离线核查与回放

```bash
# 1. 解析抓包结构，核对字节序、PJL 报头、JBIG BIH 与 Chunk 顺序
m1136-airprint inspect sample.bin

# 2. 在 Windows/macOS 上编译 USB 特性后回放验证
cargo run --features usb -- replay sample.bin
```

把 `inspect sample.bin` 的输出发回对话，即可精准对齐 `M1136Profile`（例如是否需要切换 `ZJZJ` 小端序、补充特定 PJL 指令或固件初始化序列）。
