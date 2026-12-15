# protondrive-bridge

Petite API HTTP locale au-dessus de la CLI Proton Drive, utilisée par
[ha-protondrive](../ha-protondrive) pour envoyer les sauvegardes de Home Assistant.

Pourquoi un service séparé : la CLI Proton est un binaire Bun lié à la glibc, il ne
tourne pas dans l'image Alpine/musl de Home Assistant.

## Démarrage

```bash
echo "BRIDGE_TOKEN=$(openssl rand -hex 32)" > .env
docker compose build
mkdir -p data && sudo chown 1000:1000 data   # utilisateur « bridge » du conteneur
# Connexion Proton une seule fois : la commande affiche un lien à ouvrir dans
# un navigateur (sur n'importe quel appareil). Session conservée dans ./data.
docker compose run --rm protondrive-bridge proton-drive auth login
docker compose up -d
```

Dans Home Assistant (réseau hôte), l'URL du service est `http://127.0.0.1:8787`.

La CLI range sa session dans `$XDG_DATA_HOME/proton-drive-cli/auth-session.json`
et son cache dans `$XDG_CACHE_HOME/proton-drive-cli`, soit `./data/.local/share/…`
et `./data/.cache/…` ici.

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

- Cache de la liste (aujourd'hui, un téléchargement par fichier `.json`).
