# ZSDesk

Windows 原生多标签文件管理器。把项目目录收进同一个窗口，用双栏整理素材，用空格预览文件。文件列表沿用 Windows Shell，保留系统缩略图、拖放和右键扩展。

**[下载最新版](https://github.com/qiu7824/zsdesk/releases/latest)**　·　[蓝奏云镜像](https://www.ilanzou.com/s/KuVyHor8O)　·　[使用手册](docs/user-guide.md)　·　[更新日志](CHANGELOG.md)　·　[反馈问题](https://github.com/qiu7824/zsdesk/issues)

支持 Windows 10 1809 及以上版本和 Windows 11，需 x64 系统。界面支持简体中文和英文。

## 选择下载方式

| 使用场景 | 推荐下载 |
| --- | --- |
| 第一次安装，想自己选择功能 | 在[最新发行版](https://github.com/qiu7824/zsdesk/releases/latest)下载 `full-x64-setup.exe` 结尾的安装包，按需勾选网络访问、桌面格子等组件 |
| 只想解压试用 | 在[最新发行版](https://github.com/qiu7824/zsdesk/releases/latest)下载 `full-x64.zip` 结尾的便携包，解压后运行 `ZSDesk.exe` |
| 已经装过 ZSDesk | 在「关于 ZSDesk」中检查更新，或到[发布页](https://github.com/qiu7824/zsdesk/releases/latest)下载原版型的安装包 |

便携 ZIP 解压即用，配置自动写入 `ZSDesk.exe` 旁的 `data`。换电脑时复制整个文件夹。便携版升级前请退出程序，保留原有的 `data`、`portable.flag` 和 `zsdesk-modules.ini`。标准版、网络版、桌面版、主题版和桌面盒子独立版的区别见[版本说明](docs/user-guide.md#版本)。

## 第一次使用

1. 按 **Ctrl+L** 输入路径，按 **Ctrl+T** 新建标签。用鼠标中键点击文件夹也能在新标签中打开。
2. 按 **Ctrl+D** 收藏当前目录。点收藏文件夹图标或分类打开下拉菜单，滑过相邻书签即可切换。点击文件夹名称可直接打开。
3. 在右下角切换双栏，把来源目录和目标目录并排打开。选中文件后按 **空格** 快速预览，按 **Alt+P** 打开右侧预览窗格。
4. 按 **Ctrl+F** 搜索。右键搜索结果选择「打开所在文件夹」，可以回到原目录并选中该项。

## 按使用习惯调整

从窗口右上角的 **≡** 打开设置。下表列出当前源码中的可选功能，默认关闭。已发布版本提供的功能以[发布说明](https://github.com/qiu7824/zsdesk/releases/latest)为准。

| 想做什么 | 设置位置 |
| --- | --- |
| 在命令栏直接切换名称、日期、类型和大小排序 | 布局 → 排序与文件夹标记 → 命令栏显示快捷排序 |
| 按宽度和高度整理图片、视频 | 布局 → 排序与文件夹标记 → 图片与视频分辨率排序 |
| 把常用子文件夹放在列表上方，或给文件夹加颜色标记 | 布局 → 排序与文件夹标记 → 置顶常用文件夹 / 在列表中显示颜色标记 |
| 在缩略图名称下查看目录总大小 | 布局 → 排序与文件夹标记 → 在缩略图下显示文件夹大小 |
| Ctrl + 左键单击文件夹，新开一个标签 | 标签页 → Ctrl + 左键单击文件夹新建标签页 |
| 用 WebDAV 手动同步收藏、分类、设置和格子布局 | 配置目录 → [WebDAV 同步](docs/user-guide.md#webdav-同步) |

右键收藏分类或收藏文件夹可设置书签颜色。书签栏默认使用浏览器式下拉，子分类在原处打开，按 **Backspace** 返回上一级。 右键收藏栏空白处，选择「导出收藏」保存为 HTML，或选择「导入收藏」合并到当前收藏。

开启后，可在文件夹右键菜单中置顶或设色。分辨率排序使用本机可读取的媒体属性，模型缩略图取决于对应格式的 Windows 缩略图提供程序。

<details>
<summary>更多常用设置与快捷键</summary>

| 操作 | 入口 |
| --- | --- |
| 关闭标签 / 恢复最近关闭的标签 | Ctrl+W / Ctrl+Shift+T |
| 更改缩略图大小 | Ctrl+滚轮 |
| 分别设置收藏、导航树、文件列表的打开方式 | 标签页 → 默认在新标签页中打开 |
| 移动快速访问中的固定目录 | 布局 → 导航窗格选项 → 显示图钉并自定义快速访问顺序 |
| 清理旧文件和应用缓存 | 命令栏「…」→ 空间清理。可在「清理规则」中启用扩展应用缓存和旧日志 |
| 更改系统默认文件管理器 | 系统集成 → 默认打开文件夹、磁盘和此电脑。选择「不接管系统资源管理器」可恢复 |
| 切换到英文 | ≡ → Language → English |

空间清理会先列出候选项，经确认后移入回收站。文件管理器里的「快速删除」是独立选项，默认关闭，开启后执行的是不可撤销的永久删除。

</details>

## 反馈与支持

**QQ 反馈群　1081902270**　·　[提交 Issue](https://github.com/qiu7824/zsdesk/issues/new)　·　[查看已有反馈](https://github.com/qiu7824/zsdesk/issues)

反馈时请附上 ZSDesk 版本、Windows 版本、操作步骤和实际结果。截图前请遮挡私人路径和文件名。

<details>
<summary>赞赏支持</summary>

如果 ZSDesk 帮你节省了时间，欢迎给项目点一颗 Star，也可以自愿赞赏支持开发。

![支付宝、微信和 QQ 赞赏码](docs/images/donate.png)

</details>

## 开发与许可

项目使用 Rust、Win32 和 Windows Shell。参阅[构建说明](docs/user-guide.md#构建)、[MIT 许可证](LICENSE)和[第三方组件声明](THIRD-PARTY-NOTICES.txt)。
