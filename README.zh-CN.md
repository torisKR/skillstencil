# SkillStencil

[English](README.md) · [한국어](README.ko.md) · [日本語](README.ja.md) · **简体中文** · [Français](README.fr.md)

![SkillStencil：同一份源文件生成 Codex 和 Claude Code 所需的文件](assets/skillstencil.svg)

[![Rust 1.85+](assets/rust.svg)](Cargo.toml) [![MIT](assets/mit.svg)](LICENSE)

**只维护一套项目规则和技能。写入前，先预览 Codex 和 Claude Code 将要读取的 Markdown。**

团队改了 PR 检查清单，却忘记更新其中一份副本？SkillStencil 把项目指令和具名技能放在同一个可审查的目录里，再生成两个工具各自需要的文件。CI 可以只读检查源文件和生成结果是否一致。CLI 只使用 Rust 标准库，运行时不需要安装 Codex 或 Claude Code。

## 一条命令开始使用

在目标项目的目录中打开终端，运行：

```sh
skillstencil
```

输入一条规则，例如“在 PR 中列出已运行的测试”。查看规则源文件和两个代理指令文件的实际差异。看到 `[y/N]` 时直接按回车，不会保存任何改动；要应用改动，请输入 `y` 并按回车。不需要安装代理，也不需要 API 密钥。

下次仍然运行同一条命令来添加规则。如果已有规则，可在规则提示处直接按回车以同步现有规则。新项目不会安装示例技能，托管区块以外的手写指令也会保留。

<details>
<summary>尚未安装？任选一种安装方式</summary>

如果你在 Apple Silicon Mac 上使用 Homebrew，可以从源码安装[稳定版](https://github.com/torisKR/homebrew-skillstencil)。已在搭载 Apple Silicon 的 macOS 15 上验证安装，尚未验证 Intel Mac。

```sh
brew install toriskr/skillstencil/skillstencil
```

也可以用 Rust 1.85 或更高版本和 Cargo 安装本仓库的当前版本：

```sh
cargo install --git https://github.com/torisKR/skillstencil --locked
```

</details>

可选：[添加在代理中手动调用的引导技能](docs/use-with-your-model.md)。脚本和 CI 仍可使用下面的子命令。无参数运行时，如果输入或输出被重定向，只会显示帮助信息。

## 90 秒上手

在 macOS 或 Linux 上下载本仓库后，无需全局安装即可体验同一套交互流程。你需要 Rust 1.85 或更高版本以及 Cargo。在仓库根目录打开终端，运行：

```sh
sh examples/try-wizard.sh
```

输入 `在 PR 中列出已运行的测试。` 并按回车。在最后的 `[y/N]` 提示处直接按回车即可取消，临时项目目录会保持为空。如果想查看生成的文件，在该提示处输入 `y`。这条规则会写入 `.skillstencil/rules.md`、`AGENTS.md` 和 `CLAUDE.md`。两个 `.tsv` 文件用于记录技能，本次体验无需编辑。

终端会显示临时项目的路径，退出后仍可查看。Cargo 会把构建文件放在同一临时目录下的另一个文件夹，不会放入仓库。无需账号或 API 密钥，也不会调用模型。

<details>
<summary>可选：试用脚本和 CI 使用的各条子命令</summary>

需要 Rust 1.85 或更高版本以及 Cargo。克隆或下载本仓库后，在 macOS 或 Linux 的终端中进入仓库根目录，再执行以下命令。示例会将文件写入一个新的临时目录，不改动当前工作区。

```sh
cargo build --release --locked
CLI="$PWD/target/release/skillstencil"
DEMO="$(mktemp -d)"

"$CLI" init --root "$DEMO" --apply    # 创建可编辑的示例源文件
"$CLI" sync --root "$DEMO"            # 只预览，不写入文件
"$CLI" sync --root "$DEMO" --apply    # 写入已检查的变更
"$CLI" doctor --root "$DEMO"          # 退出码 0：生成文件均为最新
```

添加一条新规则，**先不写入生成文件**：

```sh
printf '\n- 在 PR 中列出已验证的迁移。\n' >> "$DEMO/.skillstencil/rules.md"
"$CLI" sync --root "$DEMO"            # 查看两份指令文件将增加的内容
"$CLI" doctor --root "$DEMO"          # 退出码 1：生成文件需要更新
```

```console
$ "$CLI" doctor --root "$DEMO"
update   AGENTS.md
update   CLAUDE.md
current  .agents/skills/review-patch/SKILL.md
current  .claude/skills/review-patch/SKILL.md
current  .skillstencil/generated.tsv
Drift: 2 file(s). To preview, change `doctor` to `sync` in your command (e.g. `skillstencil sync`). Keep any --root argument.
```

这里只有 `AGENTS.md` 和 `CLAUDE.md` 需要更新，技能文件没有变化。整个过程不需要账号、API 密钥或模型调用。临时目录仍可通过 `$DEMO` 访问。

**在其他仓库中使用**：从本仓库的源码目录将同一个可执行文件安装到 Cargo 的 bin 目录：

```sh
cargo install --path . --locked
skillstencil --help
```

这是从本地源码安装，并非从 crates.io 安装。如果终端找不到 `skillstencil`，请将 Cargo 的 bin 目录加入 PATH，或继续直接使用示例中编译的可执行文件。

</details>

## 源文件和生成位置

| 要编辑的源文件 | Codex 读取的位置 | Claude Code 读取的位置 |
| --- | --- | --- |
| `.skillstencil/rules.md` | `AGENTS.md` | `CLAUDE.md` |
| `.skillstencil/skills.tsv` 和 `.skillstencil/skills/<id>.md` | `.agents/skills/<id>/SKILL.md` | `.claude/skills/<id>/SKILL.md` |

SkillStencil 将已生成的技能 ID 记录在 `.skillstencil/generated.tsv`。请将这份清单和生成文件一起提交，这样 `doctor` 才能报告已从源清单移除的技能。

`skills.tsv` 中每行用**一个制表符**分隔技能 ID 和说明。与 ID 同名的 Markdown 文件保存具体步骤。说明请写明何时应该使用该技能，便于智能体判断是否适用。生成文件就是普通的 Markdown，团队成员无需安装 SkillStencil 也能阅读和使用。

## 在自己的仓库中使用

1. **从工作区干净的分支开始。** 指定要修改的项目根目录。先用 `init` 预览，再加上 `--apply` 创建示例源文件。
2. **写一份值得共享的检查清单。** 例如，移动应用可以在 `review-patch` 示例中加一条：“修改离线存档机制时，验证上一版本的存档是否仍能加载，并报告结果。”适用于全项目的规则放在 `rules.md`。
3. **先预览，再写入。** 用 `sync` 查看两个工具的文件将如何变化，确认后用 `sync --apply` 应用。把源文件和生成结果放在同一个 PR 中提交。
4. **在 CI 中检查后续 PR。** 在目标仓库运行 `doctor`。退出码 `0` 表示一致，`1` 表示需要更新，`2` 表示有冲突或错误。若想在文件不同步时让 CI 检查失败，请用 `doctor`，不要用只负责预览的 `sync`。

新增技能时，在目录清单中添加一行 ID 和说明，再创建对应的 Markdown 文件。提交前检查两份生成的 `SKILL.md`。如果删掉某个 ID，而旧的生成文件还在，SkillStencil 会报告冲突。请检查后自行移动或移除旧文件，CLI 不会自动删除。

**从现有示例开始：** [移动应用发布示例](examples/mobile-release/.skillstencil)里的[发行说明技能](examples/mobile-release/.skillstencil/skills/release-notes.md)区分模拟器验证和真机验证。新项目可以复制此源目录来代替 `init`，根据团队需要修改检查清单，再预览。如果要 fork CLI 自己增加生成目标，可以从定义输出路径的 [src/adapters.rs](src/adapters.rs) 入手。

## 已有文件会怎样？

| 同步时发现 | 处理方式 |
| --- | --- |
| 手写的根目录指令文件 | 首次同步追加一个有标记的区块；之后只更新该区块，保留周围内容。 |
| 管理区块被手工修改，或同一路径已有其他方式管理的技能 | 报告冲突，不覆盖。在预检查阶段发现冲突时，也不会写入其他文件。 |
| 删除某个 ID 后，其生成文件仍然存在 | 提醒手动检查，不会删除这些旧文件，也不会清理无关技能。 |

如果有人手动改了生成文本，请先另存这些改动。把需要保留的内容移到源文件，再从确认无误的提交还原生成区块，最后重新预览。若与独立维护的技能重名，建议更换 ID。用于检测改动的标记只能防止意外覆盖，**不是签名，也不是安全边界**。

只处理你信任的仓库里提供的文本。此版本最多支持 64 个单一 Markdown 文件形式的技能，不支持带脚本或资源的完整技能目录。源文件不能含有 `@`（包括普通提及）、YAML 分隔行或 Claude 的动态 shell 语法。请在没有其他进程正在写入同一工作区时使用；预检查不是事务，也不是隔离其他进程的沙箱。

## 什么情况下不需要这个工具？

- **只有一份规则，没有共享技能：** 目前的 Claude Code 在支持的配置下可以直接读取 [AGENTS.md](https://code.claude.com/docs/en/memory#agentsmd)。
- **需要管理更多智能体、MCP 或用户级配置：** [Rulesync](https://github.com/dyoshikawa/rulesync) 支持更广。SkillStencil 只面向单个项目和两个工具。
- **想运行智能体或安装远程技能：** SkillStencil 不会启动智能体、安装远程技能、同步登录信息或强制执行权限。像审查代码一样，在交给智能体前先读一遍技能正文。

官方文档：[Codex 项目指令](https://developers.openai.com/codex/guides/agents-md/) · [Codex 技能](https://developers.openai.com/codex/skills/) · [Claude Code 指令](https://code.claude.com/docs/en/memory) · [Claude Code 技能](https://code.claude.com/docs/en/skills)

## 贡献

你的第一份贡献可以是一份简短且可复用的团队检查清单，注明何时使用、如何确认完成。修改生成逻辑时，请添加测试样例，说明输入、预期输出或冲突，并在提交 PR 前运行 Rust 测试。

采用 [MIT 许可证](LICENSE)。这是 Toris 的独立项目，与 OpenAI 或 Anthropic 无隶属关系，也未获两家公司的认可。
