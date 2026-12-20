# SkillStencil

[English](README.md) · [한국어](README.ko.md) · [日本語](README.ja.md) · [简体中文](README.zh-CN.md) · **Français**

![SkillStencil : une source commune pour Codex et Claude Code](assets/skillstencil.svg)

[![Rust 1.85+](assets/rust.svg)](Cargo.toml) [![MIT](assets/mit.svg)](LICENSE)

**Modifiez les règles et les compétences du projet au même endroit. Prévisualisez le Markdown que liront Codex et Claude Code avant de l’écrire.**

Votre équipe a modifié sa liste de contrôle des PR, mais l’un des deux outils suit encore l’ancienne version ? SkillStencil centralise les instructions du projet et les compétences nommées dans un même dossier, puis génère des fichiers Markdown à l’emplacement prévu par chaque agent. En CI, il peut signaler les écarts sans écrire de fichier. La CLI utilise uniquement la bibliothèque standard de Rust et fonctionne sans installer Codex ni Claude Code.

## Commencer avec une seule commande

Ouvrez un terminal dans le dossier de votre projet et lancez :

```sh
skillstencil
```

Saisissez une règle en une phrase, par exemple « Indiquer les tests exécutés dans chaque PR ». Vérifiez les différences affichées pour la source et les fichiers des deux agents. À la question `[y/N]`, appuyez sur Entrée pour quitter sans rien modifier, ou saisissez `y` puis Entrée pour appliquer les changements. Aucun agent ni aucune clé API ne sont nécessaires.

Relancez la même commande pour ajouter une règle. Si des règles existent déjà, appuyez sur Entrée à la première question pour les synchroniser. Aucun exemple de compétence n’est ajouté à un projet neuf. Les instructions manuscrites hors des blocs gérés sont conservées.

<details>
<summary>Pas encore installé ? Choisissez une seule méthode</summary>

Sur un Mac Apple Silicon équipé de Homebrew, installez la [version stable](https://github.com/torisKR/homebrew-skillstencil). La formule compile le code source. L’installation a été vérifiée sur macOS 15 avec Apple Silicon, mais pas sur Mac Intel.

```sh
brew install toriskr/skillstencil/skillstencil
```

Vous pouvez aussi installer la version actuelle du dépôt avec Rust 1.85 ou ultérieur et Cargo :

```sh
cargo install --git https://github.com/torisKR/skillstencil --locked
```

</details>

Facultatif : [ajouter une compétence à invoquer manuellement dans votre agent](docs/use-with-your-model.md). Les sous-commandes ci-dessous restent disponibles pour les scripts et la CI. Sans argument, si l’entrée ou la sortie est redirigée, seule l’aide est affichée.

## Essayer en 90 secondes

Sur macOS ou Linux, essayez le même assistant depuis une copie de ce dépôt, sans installation globale. Rust 1.85 ou ultérieur et Cargo sont nécessaires. Dans un terminal, à la racine du dépôt, lancez :

```sh
sh examples/try-wizard.sh
```

Saisissez `Indiquer les tests exécutés dans chaque PR.`, puis appuyez sur Entrée. À la question finale `[y/N]`, appuyez de nouveau sur Entrée pour annuler : le projet temporaire reste vide. Pour voir les fichiers, répondez plutôt `y`. Votre règle figurera dans `.skillstencil/rules.md`, `AGENTS.md` et `CLAUDE.md`. Les deux fichiers `.tsv` servent au suivi des compétences ; inutile de les modifier pour cet essai.

Le terminal affiche le chemin du projet temporaire pour que vous puissiez le consulter ensuite. Cargo place les fichiers de compilation à côté du projet, dans le même dossier temporaire, et non dans la copie du dépôt. Aucun compte, aucune clé API et aucun appel à un modèle ne sont nécessaires.

<details>
<summary>Facultatif : essayer les différentes commandes pour les scripts et la CI</summary>

Il vous faut Rust 1.85 ou une version ultérieure, ainsi que Cargo. Clonez ou téléchargez ce dépôt. Ouvrez un terminal macOS ou Linux à la racine du dépôt et lancez ces commandes. La démo écrit dans un nouveau répertoire temporaire, pas dans votre copie du dépôt.

```sh
cargo build --release --locked
CLI="$PWD/target/release/skillstencil"
DEMO="$(mktemp -d)"

"$CLI" init --root "$DEMO" --apply    # créer les fichiers sources modifiables
"$CLI" sync --root "$DEMO"            # prévisualiser sans rien écrire
"$CLI" sync --root "$DEMO" --apply    # écrire les modifications vérifiées
"$CLI" doctor --root "$DEMO"          # code de sortie 0 : tout est à jour
```

Ajoutez maintenant une règle, **sans encore l’appliquer aux fichiers générés** :

```sh
printf '\n- Indiquer dans la PR les migrations qui ont été testées.\n' >> "$DEMO/.skillstencil/rules.md"
"$CLI" sync --root "$DEMO"            # voir l’ajout dans les deux fichiers d’instructions
"$CLI" doctor --root "$DEMO"          # code de sortie 1 : des fichiers sont à actualiser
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

Seuls `AGENTS.md` et `CLAUDE.md` sont à mettre à jour. La compétence, elle, n’a pas changé. Vous n’avez besoin ni de compte, ni de clé d’API, ni d’appel à un modèle. Le répertoire temporaire reste accessible via `$DEMO`.

**Pour l’utiliser dans d’autres dépôts** : depuis le répertoire des sources, installez le même exécutable dans le répertoire bin de Cargo :

```sh
cargo install --path . --locked
skillstencil --help
```

L’installation se fait depuis les sources locales, pas depuis crates.io. Si votre terminal ne trouve pas `skillstencil`, ajoutez le répertoire bin de Cargo au PATH ou lancez directement le binaire compilé plus haut.

</details>

## Sources et fichiers générés

| Source à modifier | Fichier lu par Codex | Fichier lu par Claude Code |
| --- | --- | --- |
| `.skillstencil/rules.md` | `AGENTS.md` | `CLAUDE.md` |
| `.skillstencil/skills.tsv` et `.skillstencil/skills/<id>.md` | `.agents/skills/<id>/SKILL.md` | `.claude/skills/<id>/SKILL.md` |

SkillStencil enregistre aussi les identifiants des compétences générées dans `.skillstencil/generated.tsv`. Versionnez cet inventaire avec les résultats : il permet à `doctor` de signaler une compétence retirée du catalogue source.

Dans `skills.tsv`, séparez chaque identifiant de sa description par **une seule tabulation**. Le fichier Markdown du même nom contient les étapes à suivre. Décrivez les situations dans lesquelles la compétence est utile, pour que l’agent sache quand s’en servir. Les fichiers générés sont de simples fichiers Markdown : l’équipe peut les lire et les utiliser sans installer SkillStencil.

## L’ajouter à votre dépôt

1. **Partez d’une branche sans modification en cours.** Indiquez la racine du projet à modifier. Exécutez d’abord `init` pour prévisualiser les fichiers, puis ajoutez `--apply` pour les créer.
2. **Écrivez une liste de contrôle à partager.** Pour une application mobile, adaptez par exemple la compétence `review-patch` : « Si le système de sauvegarde hors ligne change, vérifiez qu’une sauvegarde de la version précédente s’ouvre encore et indiquez le résultat. » Gardez les règles qui valent pour tout le projet dans `rules.md`.
3. **Examinez les changements avant de les appliquer.** Lancez `sync` pour voir ce qui changera dans les fichiers des deux agents, puis `sync --apply` si le résultat vous convient. Incluez les sources et les fichiers générés dans la même PR.
4. **Vérifiez les prochaines PR en CI.** Exécutez `doctor` sur le dépôt cible : `0` indique que tout est à jour, `1` signale un écart, `2` indique un conflit ou une erreur. Pour faire échouer un contrôle CI en cas d’écart, utilisez `doctor` plutôt que `sync`, qui sert à prévisualiser.

Pour ajouter une compétence, créez une ligne avec son identifiant et sa description, puis le Markdown correspondant. Vérifiez les deux fichiers `SKILL.md` générés avant de les versionner. Si vous retirez un identifiant alors que ses anciens fichiers existent toujours, un conflit est signalé. Examinez-les avant de les déplacer ou de les supprimer : SkillStencil ne les efface pas à votre place.

**Partir d’un exemple concret :** le [profil de publication mobile](examples/mobile-release/.skillstencil) comprend une [compétence de rédaction de notes de version](examples/mobile-release/.skillstencil/skills/release-notes.md) qui distingue les observations sur simulateur des vérifications sur appareil physique. Dans un projet neuf, copiez le dossier source au lieu de lancer `init`, adaptez la liste de contrôle, puis prévisualisez. Pour créer un fork de la CLI et intégrer un autre outil, commencez par [src/adapters.rs](src/adapters.rs), où sont définis les chemins de sortie.

## Et si les fichiers existent déjà ?

| Situation détectée lors de la synchronisation | Comportement |
| --- | --- |
| Instructions rédigées à la main à la racine | La première synchronisation ajoute un bloc délimité. Les suivantes ne modifient que ce bloc, pas le texte alentour. |
| Bloc généré modifié à la main, ou compétence au même emplacement déjà gérée séparément | SkillStencil signale un conflit au lieu d’écraser le fichier. Si le conflit est détecté lors de la vérification préalable, aucun autre fichier n’est écrit. |
| Fichiers d’une compétence encore présents après le retrait de son identifiant | Ils sont signalés pour examen. Ni ces fichiers ni les compétences sans rapport ne sont supprimés. |

Si quelqu’un a modifié le texte généré, enregistrez d’abord ses changements à part. Reportez ceux qu’il faut conserver dans la source, restaurez le bloc généré depuis un commit vérifié, puis prévisualisez à nouveau. Si une compétence est gérée séparément, choisissez plutôt un autre identifiant. Le marqueur détecte les modifications accidentelles. Ce n’est **ni une signature ni une protection de sécurité**.

Ne traitez que du texte provenant de dépôts de confiance. Cette version accepte jusqu’à 64 compétences composées chacune d’un seul fichier Markdown, pas de dossiers de compétences avec scripts ou ressources. Les sources gérées ne peuvent pas contenir `@` (même pour une mention), de lignes servant de délimiteurs YAML ni de syntaxe d’exécution shell dynamique de Claude. Travaillez dans une copie de confiance au repos : la vérification préalable n’est ni une transaction ni un bac à sable qui isolerait les autres processus.

## Quand s’en passer ?

- **Un seul fichier de règles, sans compétence partagée ?** Dans les configurations compatibles, Claude Code peut lire directement [AGENTS.md](https://code.claude.com/docs/en/memory#agentsmd).
- **Besoin de gérer plus d’agents, des réglages MCP ou des paramètres utilisateur ?** [Rulesync](https://github.com/dyoshikawa/rulesync) couvre davantage de cas. SkillStencil se limite à un projet et à deux outils.
- **Besoin de lancer des agents ou d’installer des compétences distantes ?** SkillStencil ne lance pas d’assistant, n’installe aucune compétence distante, ne synchronise pas les connexions et n’impose aucune permission. Relisez le texte d’une compétence comme vous reliriez du code avant de le confier à un agent.

Documentation officielle : [instructions de projet pour Codex](https://developers.openai.com/codex/guides/agents-md/) · [compétences pour Codex](https://developers.openai.com/codex/skills/) · [instructions pour Claude Code](https://code.claude.com/docs/en/memory) · [compétences pour Claude Code](https://code.claude.com/docs/en/skills)

## Contribuer

Une petite liste de contrôle réutilisable constitue une bonne première contribution si elle indique quand l’employer et quel résultat vérifier. Pour modifier la génération, ajoutez un cas de test qui montre l’entrée, la sortie attendue ou le conflit, puis lancez les tests Rust avant d’ouvrir une PR.

Sous [licence MIT](LICENSE). Un projet indépendant de Toris, sans affiliation avec OpenAI ou Anthropic et sans approbation de leur part.
