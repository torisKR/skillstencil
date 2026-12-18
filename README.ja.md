# SkillStencil

[English](README.md) · [한국어](README.ko.md) · **日本語** · [简体中文](README.zh-CN.md) · [Français](README.fr.md)

![SkillStencil：ひとつの原本から Codex と Claude Code へ](assets/skillstencil.svg)

[![Rust 1.85+](assets/rust.svg)](Cargo.toml) [![MIT](assets/mit.svg)](LICENSE)

**プロジェクトのルールとスキルをひとつに。Codex と Claude Code が読む Markdown を、書き込む前にプレビューできます。**

チームで PR のチェックリストを変更したのに、Codex は「結合テストを実行」、Claude Code は古いまま「単体テストを実行」と案内する。次の開発者はどちらに従えばいいでしょうか？

SkillStencil は、**プロジェクトの指示と名前付きスキルを、レビューできるひとつのフォルダーで管理**します。各エージェントが読む場所に通常の Markdown を生成し、書き込む前に差分を表示します。CI では何も書き換えずに、原本と生成結果のずれを検出できます。Rust の標準ライブラリだけで動作し、Codex や Claude Code のインストールは不要です。

## 自分のプロジェクトで始める3ステップ

Rust 1.85 以降と Cargo が必要です。GitHub からインストールします。

```sh
cargo install --git https://github.com/torisKR/skillstencil --locked
```

**Codex や Claude Code を使っている方へ。** [チャットから SkillStencil を設定](docs/use-with-your-model.md)できます。プロジェクトで `skillstencil connect` を実行して確認し、`skillstencil connect --apply` で手動起動用のスキルを追加します。ターミナルだけで使う場合は下の手順へ。

ターミナルで**自分のプロジェクトのフォルダー**を開きます。すでにエージェントのルールやスキルのファイルがある場合は、差分を確認できるように未コミットの変更がない Git ブランチから始めてください。

1. `skillstencil init --apply` で編集用のひな形を作成します。`.skillstencil/rules.md` に両方のエージェントに守ってほしいルールを一つ追加します。
2. `skillstencil sync` で変更をプレビューします。ファイルには書き込みません。
3. 内容を確認したら、`skillstencil sync --apply` で変更を書き込みます。

手書きの指示は置き換えず、目印付きのブロックを追記します。生成済みのブロックが手で編集されている場合や、同じパスに別管理のスキルがある場合は、上書きせず競合を報告します。

## 90 秒で試す

Rust 1.85 以降と Cargo が必要です。このリポジトリをクローンまたはダウンロードし、macOS または Linux のシェルでリポジトリ直下から実行します。動作確認用のファイルはリポジトリ内ではなく、新しい一時ディレクトリに生成されます。

```sh
cargo build --release --locked
CLI="$PWD/target/release/skillstencil"
DEMO="$(mktemp -d)"

"$CLI" init --root "$DEMO" --apply    # 編集用のひな形を作成
"$CLI" sync --root "$DEMO"            # プレビュー：書き込みなし
"$CLI" sync --root "$DEMO" --apply    # 確認した変更を反映
"$CLI" doctor --root "$DEMO"          # 終了コード 0：生成結果は最新
```

チームのルールを一行追加し、**まだ反映せずに**確認してみましょう。

```sh
printf '\n- PR に検証したマイグレーションを記載する。\n' >> "$DEMO/.skillstencil/rules.md"
"$CLI" sync --root "$DEMO"            # 両方の指示ファイルへの差分を表示
"$CLI" doctor --root "$DEMO"          # 終了コード 1：再生成が必要
```

```console
$ "$CLI" doctor --root "$DEMO"
update   AGENTS.md
update   CLAUDE.md
current  .agents/skills/review-patch/SKILL.md
current  .claude/skills/review-patch/SKILL.md
current  .skillstencil/generated.tsv
Drift: 2 file(s). Run sync to preview.
```

差分があるのは `AGENTS.md` と `CLAUDE.md` の 2 ファイルで、スキルは変わっていません。一時ディレクトリは `$DEMO` に残ります。試すのにアカウント、API キー、モデル呼び出しは不要です。

**別のリポジトリでも使うには**、ソースのチェックアウトから同じバイナリを Cargo の bin ディレクトリにインストールします。

```sh
cargo install --path . --locked
skillstencil --help
```

crates.io からではなく、手元のソースからインストールします。コマンドが見つからない場合は Cargo の bin ディレクトリを PATH に追加するか、先ほどビルドしたバイナリを直接使ってください。

## 原本と生成先

| 編集する原本 | Codex が読むファイル | Claude Code が読むファイル |
| --- | --- | --- |
| `.skillstencil/rules.md` | `AGENTS.md` | `CLAUDE.md` |
| `.skillstencil/skills.tsv` と `.skillstencil/skills/<id>.md` | `.agents/skills/<id>/SKILL.md` | `.claude/skills/<id>/SKILL.md` |

生成したスキルの ID は `.skillstencil/generated.tsv` に記録されます。この一覧も生成ファイルと一緒にコミットしてください。原本の一覧から外れたスキルを `doctor` が検出するために使います。

`skills.tsv` には、スキルの ID と説明を **タブ一つ**で区切って記入します。同じ ID の Markdown に作業手順を記述します。説明には、そのスキルをどんな場面で使うのかを具体的に書くと、エージェントが判断しやすくなります。生成結果は普通の Markdown なので、チームメンバーは SkillStencil をインストールしなくても読んで使えます。

## 自分のリポジトリで使う

1. **変更のないブランチから始める。** 対象プロジェクトのルートを指定し、まず `init` で確認します。`--apply` を付けると原本のひな形が作られます。
2. **チームのチェックリストを書く。** たとえばモバイルアプリなら、サンプルの `review-patch` に「オフライン保存の仕様を変えたら、前バージョンの保存データが読み込めるか確認する」と追加します。チーム全体の一般ルールは `rules.md` に置きます。
3. **プレビューしてから反映する。** `sync` で両方の生成先への変更を確認し、問題がなければ `sync --apply` を実行します。原本と生成結果は同じ PR に含めます。
4. **今後の PR を CI で確認する。** 対象リポジトリに対して `doctor` を実行します。終了コードは `0` が最新、`1` が差分あり、`2` が競合またはエラーです。`sync` はプレビュー用なので、差分で CI を失敗させたい場合は `doctor` を使います。

スキルを増やすには、ID と説明の行と、それに対応する Markdown を追加します。コミット前に両方の `SKILL.md` を確認してください。ID を削除した場合、以前の生成ファイルが残っていると競合として報告されます。内容を確認して自分で移動または削除してください。CLI は自動で削除しません。

**実用的なひな形から始める：** [モバイルリリース用の原本](examples/mobile-release/.skillstencil)には、シミュレーターでの確認と実機検証を分けて記録する[リリースノート用スキル](examples/mobile-release/.skillstencil/skills/release-notes.md)があります。新しいプロジェクトでは `init` の代わりにこのフォルダーをコピーし、チェック項目を調整してプレビューできます。生成処理をフォークして対象を増やすなら、出力先を定義する [src/adapters.rs](src/adapters.rs) が出発点です。

## 既存のファイルはどうなる？

| 同期時に見つかったもの | 動作 |
| --- | --- |
| 手書きのルート指示ファイル | 初回に印付きのブロックを追記します。以降、更新するのはブロック内だけです。 |
| 人が編集した管理ブロックや、既に別の方法で管理している同名スキル | 上書きせず、競合として報告します。事前確認で競合が見つかった場合は、ほかのファイルにも書き込みません。 |
| ID を削除した後も残っている生成済みスキル | 手動確認を促します。古い生成結果や無関係なスキルは削除しません。 |

生成部分にチームメンバーが加えた変更は、まず別の場所に控えてください。必要な変更を原本に移し、生成部分を正常なコミットの内容に戻してから、再度プレビューします。独立して管理するスキルとの名前の重複は、別の ID を選んで避けてください。変更検出用の印は、誤編集を見つけるためのもので、**署名でもセキュリティ境界でもありません**。

信頼できるリポジトリのテキストだけを扱ってください。このバージョンは単一 Markdown ファイルのスキルを最大 64 個まで扱い、スクリプトや画像などを含むスキル一式には対応しません。原本内の `@`（メンションを含む）、YAML の区切り行、Claude の動的シェル記法は受け付けません。他のプロセスが同じ作業ツリーを書き換えていない状態で使ってください。事前確認はトランザクションでも、プロセスを隔離するサンドボックスでもありません。

## 使わなくてもよいケース

- **指示ファイルがひとつで、共有スキルがない場合：** 現行の Claude Code は対応した設定なら [AGENTS.md](https://code.claude.com/docs/en/memory#agentsmd) をそのまま読めます。
- **さらに多くのエージェント、MCP、ユーザー全体の設定が必要な場合：** [Rulesync](https://github.com/dyoshikawa/rulesync) がより広い範囲に対応しています。SkillStencil の対象はひとつのプロジェクトと 2 つのツールです。
- **エージェントの実行やスキルの配布が目的の場合：** SkillStencil はエージェントの起動、リモートスキルのインストール、ログイン情報の同期、権限の強制を行いません。スキルの本文はコードと同じように、使わせる前に確認してください。

公式資料：[Codex のプロジェクト指示](https://developers.openai.com/codex/guides/agents-md/) · [Codex のスキル](https://developers.openai.com/codex/skills/) · [Claude Code の指示](https://code.claude.com/docs/en/memory) · [Claude Code のスキル](https://code.claude.com/docs/en/skills)

## コントリビュート

使う場面が明確で、結果を確認できる小さなチェックリストは、初めての貢献にぴったりです。生成処理を変更する場合は、入力と期待される出力または競合を示すテストを追加し、PR を開く前に Rust のテストを実行してください。

[MIT ライセンス](LICENSE)。Toris の独立プロジェクトであり、OpenAI や Anthropic の公式製品ではなく、両社の推奨・承認を受けたものでもありません。
