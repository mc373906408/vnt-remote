# Agent Note: Windows Inno 安装器使用原生管理员提权

Status: implemented

## Problem

beta7 的 Windows setup 在普通用户启动时进入脚本自提权分支。脚本通过 `Exec(ExpandConstant('{srcexe}'), ...)` 再次启动当前安装程序，并附加 `/ALLUSERS` 与静默参数。真实安装时该启动返回 Windows 的“拒绝访问”，安装向导无法继续。安装程序自身重启还让 UAC 边界依赖于当前文件路径和正在运行的 Setup 进程。

## Decision

单一 Inno Setup 安装包使用 `PrivilegesRequired=admin`，由 Inno Setup 的管理员 manifest 在进入安装脚本前请求 UAC 提权。安装脚本不再重新执行 `{srcexe}`，也不再通过 `PrivilegesRequired=lowest` 和 `/ALLUSERS` 组合模拟提权。

`/UPDATE` 和 `/R` 仍作为 Tauri updater 的兼容参数保留。管理员安装进程直接执行服务停止、文件替换、服务注册和应用重启，普通启动继续显示安装向导。

## 关联笔记审计

- [Windows 与 macOS 应用内签名更新](../process/2026-12-22-signed-in-app-updates.md)：部分取代。本篇继续持有单一 setup、签名清单和 `/UPDATE`、`/R` 参数决定，提权实现改为 Inno 原生管理员模式。
- [Windows Inno Setup](../process/2026-12-09-windows-inno-setup.md)：部分取代。本篇修正兼容旧 Tauri 参数时的自重启提权实现，保留服务生命周期和旧 NSIS 迁移边界。
- [Release 仅发布安装包和 DMG](../process/2026-12-22-release-installers-only.md)：部分重叠。本篇继续沿用单一 Windows setup 的发布形态。

## Alternatives considered

- 保留脚本自重启并继续调用 `{srcexe}`：可以让普通进程先显示自己的错误处理，但真实安装已经证明该路径会得到拒绝访问，而且提权边界取决于当前 Setup 进程。
- 继续维护独立的静默 update.exe：可以把交互安装和更新提权分开，但会恢复两份安装载荷、签名和发布清单，违背单一 setup 的发布决定。
- 改成 per-user 安装：可以减少 UAC 提示，但无法可靠写入 HKLM 注册表或安装 SYSTEM 被控服务。

## Consequences

安装程序启动时由 Windows 显示 UAC 提示，应用内更新也在同一个签名 setup 中完成管理员安装。setup 不再依赖自身二次启动，安装向导可以从下载目录等普通用户路径启动。服务安装、升级、卸载和旧 NSIS 清理继续在管理员上下文执行。

## Verification

新增打包回归断言，确保脚本保留 `PrivilegesRequired=admin` 且不调用 `{srcexe}`。Windows CI 重新编译 Inno Setup 安装包，并对生成的 beta7 setup 做本地 SHA-256 校验。真实 Windows 交互安装需要在用户机器上确认 UAC 后能进入目录选择和服务安装步骤。
