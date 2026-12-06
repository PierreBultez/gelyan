# Gelyan

> 🇬🇧 **[Read in English (README.md)](README.md)** — *La documentation technique (`docs/`) et les directives agents (`AGENTS.md`) sont rédigées en anglais (*English-first*) pour faciliter les contributions open source.*

**Gelyan** est un moteur e-commerce open-source haute performance, conçu en France **from scratch en Rust** (`Tokio` + `Axum` + `sqlx` 0.9 + **PostgreSQL 18+**) et accompagné d'un back-office d'administration et d'un storefront SSR modernes en **Angular v22**.

> **Statut** : Sprint 4a technique terminé (migration SQL Sprint 4 avec `webhook_events`, `payment_refunds` et catégories TVA EN 16931 sur `tax_classes` ; affichage monétaire localisé côté serveur avec espace fine insécable U+202F en `fr-FR` ; moteur TVA EN 16931 complet avec CRUD `tax_rules` `WITHOUT OVERLAPS`, suivi du seuil OSS UE 10 000 € et bascule art. 293 B ; `gelyan-shipping-standard` forfait / franco / grilles UE ; `gelyan-payment-stripe` Checkout Sessions, webhook HMAC idempotent et garde de remboursement automatique ; écrans Admin 3 axes incluant `on_hold`, commentaires d'audit, annulation pré-facture, registre des remboursements et vue TVA/OSS). Le Sprint 4b (intégration du Design System Kopang « Granite » sur le storefront + E2E Playwright + axe WCAG 2.1 AA) suit immédiatement pour clôturer le P0 (`v0.3`).  
> **Avertissement juridique** : Gelyan est conçu autour des réglementations e-commerce françaises et européennes, mais ses auteurs ne sont pas juristes ni fiscalistes. Chaque marchand déployant Gelyan en production reste responsable de la validation juridique, fiscale et des obligations liées aux logiciels de caisse (*BOI-TVA-DECLA-30-10-30-20260325* — en particulier, Stripe est un Établissement de Monnaie Électronique et ne bénéficie **pas** automatiquement de la tolérance BOFiP § 35).

---

## Objectifs de conception

- **Conçu en France pour la conformité FR / UE** : pensé dès le socle pour la TVA **EN 16931** (dont franchise art. 293 B et suivi OSS 10 000 €), la facturation **Factur-X (PDF/A-3 + XMP)**, le prix le plus bas sur 30 jours (Omnibus), la rétractation en 2 étapes sans connexion (*« Renoncer au contrat ici »* / *« Confirmer la rétractation »*, art. D221-5), le bouton légal art. L221-14, les champs GPSR et prix à l'unité de mesure, la garantie légale et le médiateur, les règles CNIL, le RGPD à deux vitesses + export des données (conservation 10 ans à compter de la clôture de l'exercice), la livraison en point relais et l'accessibilité RGAA / WCAG 2.1 AA.
- **Fiabilité & vitesse de Rust** : SQL vérifié à la compilation (`sqlx` + `time`/`jiff`, sans `chrono` non maintenu), zéro flottant pour l'argent (`rust_decimal`, arrondi commercial unique `MidpointAwayFromZero` et formatage exclusif via `Money::display()`), réservations atomiques anti-survente en ordre trié et passage de commande idempotent en 3 temps.
- **Infrastructure native sobre (zéro Docker)** : binaire Rust compilé + **PostgreSQL 18+** + **Meilisearch Community Edition** (binaire natif Rust, MIT) + serveur SSR Node pour le storefront.
- **API-First & Anti-Waterfall** : contrat OpenAPI 3.1 (`utoipa` 6) générant un SDK `fetch` agnostique (`packages/sdk-core`) et un SDK Angular v22 `httpResource` (`packages/sdk-angular`) via **Orval 8**, avec résolution complète d'une page boutique en **1 seul appel API sans cookie** (`GET /api/store/v1/resolve?path=...`).
- **Extensibilité Rust native** : composition statique par crates Cargo via un crate stable sans Axum (`gelyan-ext`) et **configuration déclarative des modules** rendue automatiquement dans l'Admin Angular v22.

---

## Stack technique

| Couche | Technologie |
| :--- | :--- |
| **Backend** | Rust · Tokio · Axum · `sqlx` 0.9 · `utoipa` 6 · `rust_decimal` · `time` + `jiff` |
| **Base de données** | PostgreSQL 18+ (`uuidv7()`, `WITHOUT OVERLAPS`, `JSONB`, `ltree`, `pg_trgm`) |
| **Recherche & Facettes** | **Meilisearch Community Edition** (binaire natif Rust, MIT) via `gelyan-search-meilisearch` |
| **Contrat SDK** | OpenAPI 3.1 → **Orval 8** (`packages/sdk-core` + `packages/sdk-angular`, TypeScript `~6.0`) |
| **Back-Office Admin** | Angular v22 · Angular Material & CDK v22 (MIT) · Tailwind CSS · Vitest |
| **Storefront (v1.0)** | Angular v22 SSR (`@angular/ssr`, hydratation incrémentale) · Tailwind CSS |

---

## Documentation

La documentation technique complète se trouve dans `docs/` (en anglais) :
- [01 — Vision, Périmètre v1.0 & Boutique de Démonstration](docs/01-vision-and-scope.md)
- [02 — Inventaire des fonctionnalités & Priorités (P0 → P3)](docs/02-feature-inventory-and-priorities.md)
- [03 — Architecture technique](docs/03-technical-architecture.md)
- [04 — Modèle de données (PostgreSQL 18+)](docs/04-data-model.md)
- [05 — Roadmap & Sprints P0 (tranche verticale)](docs/05-roadmap-and-sprints.md)
- [Spécification — TVA EN 16931, Arrondis, Territorialité & Omnibus](docs/specs/vat-and-rounding.md)
- [Spécification — Checkout, Machine à États Commande & Paiements](docs/specs/checkout-and-payment-state-machine.md)
- [sources.md](sources.md) — Sources publiques approuvées (méthode Clean Room).
- [AGENTS.md](AGENTS.md) — Directives agnostiques et méthode Clean Room.

---

## Licence

Double licence open-source **`MIT OR Apache-2.0`** (`LICENSE-MIT` et `LICENSE-APACHE` intégrés au Sprint 0).
