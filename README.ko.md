# SkillStencil

[English](README.md) · **한국어** · [日本語](README.ja.md) · [简体中文](README.zh-CN.md) · [Français](README.fr.md)

![한 원본에서 AGENTS.md와 CLAUDE.md를 만드는 SkillStencil](assets/skillstencil.svg)

[![Rust 1.85+](assets/rust.svg)](Cargo.toml) [![MIT](assets/mit.svg)](LICENSE)

프로젝트 규칙과 스킬은 한 곳에서 편집하세요. 저장소에 쓰기 전에 Codex와 Claude Code가 읽을 Markdown이 어떻게 달라지는지 확인할 수 있습니다.

PR 점검표가 바뀌면 두 에이전트의 파일을 따로 고치는 대신 `.skillstencil/`의 원본만 수정하세요. 로컬에서는 `sync`로 변경 내용을, CI에서는 `doctor`로 갱신이 필요한 파일을 확인합니다. 두 에이전트를 설치할 필요는 없습니다.

## 명령어 하나로 시작하기

규칙을 적용할 프로젝트 폴더에서 터미널을 열고 실행하세요.

```sh
skillstencil
```

규칙 입력란에 `PR에 실행한 테스트를 적어 주세요.`처럼 한 문장을 쓰세요. 두 에이전트가 읽을 파일과 원본이 어떻게 바뀌는지 바로 보여 줍니다. 마지막 `[y/N]`에서 Enter만 누르면 아무것도 저장하지 않고 끝납니다. 반영하려면 `y`를 입력하고 Enter를 누르세요. 에이전트 설치나 계정, API 키는 필요 없습니다.

다음에도 같은 명령어를 쓰세요. 규칙을 한 줄 더 적거나, 규칙 입력란에서 Enter를 눌러 기존 규칙만 동기화할 수 있습니다. 같은 줄은 중복 추가하지 않으며 새 프로젝트에 예제 스킬을 설치하지 않습니다. 관리 영역 밖의 기존 메모는 보존합니다.

<details>
<summary>아직 설치하지 않았다면: 설치 방법 한 가지 선택</summary>

Apple Silicon Mac에서 Homebrew를 쓴다면 [안정 버전](https://github.com/torisKR/homebrew-skillstencil)을 설치하세요. 소스로 빌드하는 방식이며 Apple Silicon macOS 15에서 설치를 확인했습니다. Intel Mac 설치는 아직 검증하지 않았습니다.

```sh
brew install toriskr/skillstencil/skillstencil
```

또는 Rust 1.85 이상과 Cargo로 이 저장소의 현재 버전을 설치하세요.

```sh
cargo install --git https://github.com/torisKR/skillstencil --locked
```

</details>

선택 사항: [에이전트 채팅에서 직접 호출하는 스킬 설정](docs/use-with-your-model.md). 아래 개별 명령어는 스크립트와 CI에서도 그대로 쓸 수 있습니다. 인자 없이 입력이나 출력을 리디렉션하면 도움말만 표시합니다.

[임시 폴더에서 체험하기](#90초-체험) · [포크할 출시 점검표](examples/mobile-release/.skillstencil) · [기존 파일 처리](#이미-파일이-있는-프로젝트라면)

## 90초 체험

macOS나 Linux에서 저장소를 내려받았다면 전역 설치 없이 같은 화면을 체험할 수 있습니다. Rust 1.85 이상과 Cargo가 필요합니다. 저장소 루트에서 터미널을 열고 실행하세요.

```sh
sh examples/try-wizard.sh
```

`PR에 실행한 테스트를 적어 주세요.`를 입력하고 Enter를 누르세요. 마지막 `[y/N]`에서 Enter만 누르면 취소되고 임시 프로젝트는 빈 폴더로 남습니다. 파일을 보고 싶다면 그 자리에서 `y`를 입력하세요. 규칙 한 줄이 `.skillstencil/rules.md`, `AGENTS.md`, `CLAUDE.md`에 들어갑니다. `.tsv` 파일 두 개는 스킬 목록을 관리하는 용도라 이 체험에서는 편집할 필요가 없습니다.

터미널에 표시된 임시 프로젝트 경로에서 결과를 확인할 수 있습니다. 빌드 파일도 저장소가 아닌 같은 임시 디렉터리의 별도 폴더에 생성됩니다. 계정이나 API 키는 필요 없고 모델도 호출하지 않습니다.

<details>
<summary>선택: 스크립트·CI용 개별 명령어 체험</summary>

Rust 1.85 이상과 Cargo가 필요합니다. 이 저장소를 내려받은 뒤 macOS 또는 Linux 셸에서 저장소 루트를 열고 실행하세요. 생성 대상은 현재 작업 폴더가 아닌 새 임시 폴더입니다.

```sh
cargo build --release --locked
CLI="$PWD/target/release/skillstencil"
DEMO="$(mktemp -d)"

"$CLI" init --root "$DEMO" --apply   # 편집할 원본 생성
"$CLI" sync --root "$DEMO"           # 미리보기, 파일 변경 없음
"$CLI" sync --root "$DEMO" --apply   # 확인한 변경 적용
"$CLI" doctor --root "$DEMO"         # 종료 코드 0: 모두 최신
```

팀 규칙을 한 줄 추가해 보세요. 이번에는 적용하지 않습니다.

```sh
printf '\n- PR에 검증한 마이그레이션을 적는다.\n' >> "$DEMO/.skillstencil/rules.md"
"$CLI" sync --root "$DEMO"           # 두 규칙 파일에 추가될 줄 확인
```

이제 원본과 생성본을 비교해 보세요. 규칙 파일 두 개만 갱신 대상이고, 스킬과 스킬 목록은 그대로입니다. 아래 검사는 파일을 쓰지 않고 종료 코드 `1`을 반환합니다.

```console
$ "$CLI" doctor --root "$DEMO"
update   AGENTS.md
update   CLAUDE.md
current  .agents/skills/review-patch/SKILL.md
current  .claude/skills/review-patch/SKILL.md
current  .skillstencil/generated.tsv
Drift: 2 file(s). To preview, change `doctor` to `sync` in your command (e.g. `skillstencil sync`). Keep any --root argument.
```

계속 사용하려면 소스 저장소에서 다음을 실행합니다. crates.io가 아니라 방금 확인한 로컬 소스에서 설치합니다. 설치 후 명령이 보이지 않으면 Cargo의 bin 디렉터리를 PATH에 추가하거나 위에서 빌드한 바이너리를 사용하세요.

```sh
cargo install --path . --locked
skillstencil --help
```

</details>

## 어떤 파일을 수정하나요?

| 편집할 원본 | Codex용 결과 | Claude Code용 결과 |
| --- | --- | --- |
| `.skillstencil/rules.md` | `AGENTS.md` | `CLAUDE.md` |
| `.skillstencil/skills.tsv`와 `.skillstencil/skills/<id>.md` | `.agents/skills/<id>/SKILL.md` | `.claude/skills/<id>/SKILL.md` |

어떤 스킬을 전에 생성했는지는 `.skillstencil/generated.tsv`에 기록합니다. 이 파일도 생성본과 함께 커밋하세요.

`skills.tsv`의 한 줄은 **스킬 ID, 탭 한 개, 어떤 요청에 쓸지 설명**하는 문구로 구성됩니다. 같은 ID의 Markdown에는 실제 작업 단계를 적습니다.

## 내 프로젝트에 도입하기

1. 새 브랜치에서 프로젝트 루트를 대상으로 `init`을 미리 보고, 괜찮으면 `--apply`로 원본을 생성하세요.
2. 예제 `review-patch`를 팀에 맞게 바꿔 보세요. 게임 앱이라면 “저장 방식을 바꿀 때 이전 버전의 세이브가 열리는지 확인하고 PR에 결과를 적는다”처럼 결과가 눈에 보이는 항목이 좋습니다.
3. `sync`로 미리 보고 `sync --apply`로 반영합니다. 원본과 생성 파일은 같은 PR에 넣으세요.
4. CI에서는 `doctor`를 사용하세요. 종료 코드 `0`은 최신, `1`은 갱신 필요, `2`는 충돌 또는 오류입니다. 카탈로그에서 뺀 스킬의 이전 생성본이 남아 있으면 충돌로 표시합니다. 자동으로 삭제하지 않으므로 직접 검토한 뒤 옮기거나 정리하세요.

**포크해서 시작하기:** [모바일 출시 프로필](examples/mobile-release/.skillstencil)에는 시뮬레이터에서 확인한 내용과 실기기 검증을 구분해 [릴리스 노트를 쓰는 스킬](examples/mobile-release/.skillstencil/skills/release-notes.md)이 들어 있습니다. 새 프로젝트라면 `init` 대신 이 원본 폴더를 복사한 뒤 팀의 점검표로 바꿔 보세요. CLI 자체를 포크해 다른 도구를 지원하려면 [src/adapters.rs](src/adapters.rs)의 출력 경로 표부터 살펴보세요.

## 이미 파일이 있는 프로젝트라면

손으로 작성한 루트 규칙 파일은 통째로 바꾸지 않습니다. 첫 반영 때 표시된 구간을 덧붙이고 다음부터 그 안만 갱신합니다. 누군가 그 구간을 직접 수정했거나 같은 경로에 다른 사람이 관리하는 스킬이 있으면 충돌로 멈춥니다. 사전 검사에서 충돌을 발견하면 다른 파일도 쓰지 않습니다.

동료가 생성본에 추가한 문장은 먼저 따로 보관한 뒤 원본에 반영하고, 생성 구간을 정상 커밋의 내용으로 복원해 다시 미리 보세요. 독립적으로 관리할 스킬과 이름이 겹친다면 새 스킬의 ID를 바꾸는 편이 안전합니다. 변경 감지 표식은 실수로 인한 덮어쓰기를 막기 위한 것으로, 위변조 방지용 서명이 아닙니다.

이 버전은 스크립트·이미지 폴더가 아닌 단일 Markdown으로 된 스킬을 최대 64개까지 다룹니다. 원본에서 일반 멘션을 포함한 `@`, YAML 구분 줄, Claude의 동적 셸 실행 표기는 지원하지 않습니다. 다른 프로세스가 같은 파일을 쓰는 중에는 실행하지 마세요. 사전 검사로 방지하는 충돌과 달리, 디스크 오류 등 적용 중 실패는 일부 파일에 반영될 수 있습니다.

두 에이전트에서 함께 쓸 스킬은 없고 루트 규칙 하나면 충분한 프로젝트라면 도구를 늘리지 않아도 됩니다. 현재 Claude Code는 [일부 설정에서 AGENTS.md를 직접 읽습니다](https://code.claude.com/docs/en/memory#agentsmd). 더 많은 도구나 전역 설정을 관리하려면 [Rulesync](https://github.com/dyoshikawa/rulesync)도 살펴보세요.

이 도구는 에이전트를 실행하거나 권한을 강제하지 않고, 외부 스킬을 설치하지도 않습니다. 다른 사람의 스킬을 포크할 때는 코드처럼 본문부터 검토하세요.

기여는 사용 시점과 완료 조건이 뚜렷한 팀 점검표부터 시작할 수 있습니다. 생성 로직을 바꾼다면 원본과 예상 결과 또는 충돌 사례를 테스트에 추가해 주세요. [MIT 라이선스](LICENSE)로 배포하는 Toris의 독립 프로젝트이며, OpenAI 또는 Anthropic의 공식 제품이 아닙니다.
