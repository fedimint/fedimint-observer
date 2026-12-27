![](observer.png)
# Fedimint Observer
Fedimint Observer is intended to become the "mempool.space for Fedimint". Due to the privacy properties of Fedimint it
won't be able to show concrete transaction flows, but transfers in and out of single federations are visible. By making
clear to users what is and isn't visible I hope to make Fedimint more transparent and thus more trustworthy.
Furthermore, I hope that it can inform developer decisions around improving privacy by having access to easily queryable
federation data to quantify possible privacy improvements.

Currently, Fedimint Observer consists of three sub-APIs: the Federation Observer, the Federation Inspector and a
small Nostr API (`/nostr/*`) for federation announcements and ratings.

## Federation Observer
This is likely the component that most people are actively exposed to. It is a server application that scans a list of
federations for their publicly available data (session log, announcements, …) and writes the data to a postgres
database. The data is then exposed via a REST API.

These APIs live under the `/federations` path, you can find all the endpoints in [`fmo_core/src/federation/mod.rs`](fmo_core/src/federation/mod.rs).
One example is the [`/federations`](https://observer.fedimint.org/api/federations) endpoint itself that returns a list
of all federations that are being observed.

This API powers https://observer.fedimint.org. The public dashboard’s totals and activity cover only the public
federations listed by that Observer. The frontend lives in `fmo_frontend_react` and uses React and TypeScript.

Fedimint module support lives in independent crates under `fmo_modules/`.
Mint, wallet and Lightning each have separate v1 and v2 implementations; the
default server registers all six in the same application.

When it comes to stability guarantees, database migrations preserve historic data. A populated database upgrades
in place from schema v11 or newer; older databases first need the previous release, which still carries the data
backfills for those versions. The API under `/federations` isn't stable at this point and I'd recommend to subscribing to
changes in Fedimint Observer if building against it.

## Federation Inspector
The lesser-known component is an API under the `/config` path it can be used to get a JSON-encoded version of the
federation config if you have an invite code. The first time it fetches the config from the federation using the invite
code, after that it will return a version cached in memory. The endpoints can be found
in [`fmo_core/src/config/mod.rs`](fmo_core/src/config/mod.rs).

This service is already used by [bitcoinmints.com](https://bitcoinmints.com/?tab=mints&showFedimint=true) and can thus
be considered kinda stable.

## Development
[ARCHITECTURE.md](ARCHITECTURE.md) describes how the code is laid out, how data moves through it and where new code belongs.

Fedimint Observer comes with a [Nix](https://nixos.org/) development environment (`nix develop`) providing Rust, `just`, and local PostgreSQL (`PGHOST`, `PGPORT`, and `PGUSER` are exported automatically).

### Backend & local database
```bash
nix develop
cp sample.env .env
set -a; source .env; set +a

just pg_start    # start local PostgreSQL in .pg_dev
just run         # run fmo_server on http://127.0.0.1:3000 (use `just watch` to auto-reload)
```

Useful backend commands inside `nix develop`:
* `just clippy` / `just check`: fast workspace compile and lint check
* `just test`: run unit tests across all Rust crates
* `just test-postgres`: on the `PGHOST`/`PGPORT`/`PGUSER` server (after `just pg_start`), create scratch databases, run the schema migration and `postgres_*` integration tests, then drop them
* `just final-check`: run pre-commit checks, clippy, doc tests, and workspace unit tests before opening a PR
* `just pg_stop`, `just pg_backup`, `just pg_restore BACKUP_FILE`: manage or reset the local `.pg_dev` database

### Frontend
Requires Node.js `>=22.12` (not included in the Nix dev shell). From `fmo_frontend_react/`:
```bash
npm ci
VITE_FMO_API_BASE_URL=http://127.0.0.1:3000 npm run dev
npm run lint && npm run build && npm test
```

See [fmo_frontend_react/README.md](fmo_frontend_react/README.md) for frontend structure and [AGENTS.md](AGENTS.md) for the crate, module, and database layout.

## Deployment

See [OPERATIONS.md](OPERATIONS.md) for running, upgrading and monitoring the observer: process layout, tuning limits, the recommended egress firewall, and reverse proxy settings.

I currently run the public instance at https://observer.fedimint.org using the following nix config:

```nix
{ lib, pkgs, fedimint-observer, system, ... }: let
   fmo = fedimint-observer.legacyPackages."${system}";
 in {
  systemd.services.fedimint-observer = {
    enable = true;
    wantedBy = [ "multi-user.target" ];
    environment = {
      FO_BIND = "127.0.0.1:5000";
      FO_DATABASE = "postgresql:///fmo?user=fmo";
    };
    serviceConfig = {
      # Holds `FO_ADMIN_AUTH=<long random secret>`, the admin token for
      # scripts. Values in `environment` end up world-readable in the Nix
      # store. To add federations from the frontend's /admin page with a Nostr
      # key instead, see "Admin access" in OPERATIONS.md.
      EnvironmentFile = "/var/lib/secrets/fedimint-observer.env";
      ExecStart = ''
        ${fmo.fmo_server}/bin/fmo_server
      '';
      User = "fmo";
      Group = "fmo";
      Restart = "always";
      RestartSec = "10s";
    };
  };

  services.postgresql = {
    enable = true;
    ensureDatabases = [ "fmo" ];
    ensureUsers = [
      { name = "fmo"; }
    ];
    initialScript = pkgs.writeText "backend-initScript" ''
      GRANT ALL PRIVILEGES ON DATABASE fmo TO fmo;
      \c fmo
      GRANT ALL ON SCHEMA public TO fmo;
    '';
  };

  services.nginx = {
    enable = true;
    virtualHosts."observer.fedimint.org" = {
      enableACME = true;
      forceSSL = true;
      # Pass the public API URL so llms.txt contains absolute links.
      root = fmo.fmo_frontend_react "https://observer.fedimint.org/api";
      locations."/" = {
        extraConfig = ''
          try_files $uri $uri/ /index.html;
        '';
      };
      locations."/api/" = {
        proxyPass = "http://127.0.0.1:5000/";
      };
    };
  };

  users.users."fmo" = {
    isSystemUser = true;
    group = "fmo";
  };
  users.groups."fmo" = {};
}
```
