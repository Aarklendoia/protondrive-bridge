# protondrive-bridge

Petite API HTTP locale au-dessus de la CLI Proton Drive, utilisée par
[ha-protondrive](../ha-protondrive) pour envoyer les sauvegardes de Home Assistant.

Pourquoi un service séparé : la CLI Proton est un binaire Bun lié à la glibc, il ne
tourne pas dans l'image Alpine/musl de Home Assistant.

## Démarrage

```bash
echo "BRIDGE_TOKEN=$(openssl rand -hex 32)" > .env
docker compose build
# Connexion Proton une seule fois, session conservée dans ./data
docker compose run --rm protondrive-bridge proton-drive login   # TODO : commande exacte
docker compose up -d
```

## API

Toutes les routes sauf `/health` demandent `Authorization: Bearer <BRIDGE_TOKEN>`.

| Méthode | Route | Rôle |
|---|---|---|
| GET | `/health` | vérification |
| GET | `/backups` | liste des métadonnées |
| GET | `/backups/{id}/meta` | métadonnées d'une sauvegarde |
| GET | `/backups/{id}` | téléchargement de l'archive |
| PUT | `/backups/{id}` | envoi de l'archive, métadonnées dans `X-Backup-Metadata` (JSON en base64) |
| DELETE | `/backups/{id}` | suppression |

Stockage distant : `{id}.tar` + `{id}.json` dans `PROTON_DRIVE_DIR`.

## Reste à faire

- Vérifier la syntaxe des sous-commandes dans `src/cli.rs` (`proton-drive --help`).
- Emplacement de la session de la CLI dans le conteneur.
- Cache de la liste (aujourd'hui, un téléchargement par fichier `.json`).
