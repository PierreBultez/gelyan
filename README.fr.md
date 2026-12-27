# Gelyan

> 🇬🇧 **[Read in English (README.md)](README.md)** — *La documentation technique (`docs/`) et les directives agents (`AGENTS.md`) sont rédigées en anglais (*English-first*) pour faciliter les contributions open source.*

**Le moteur e-commerce pensé pour les règles françaises et européennes — Rust au cœur, Angular en surface.**

`Rust` · `PostgreSQL 18+` · `Meilisearch CE` · `Angular v22 SSR` · `Zéro Docker`

[Démarrage rapide](#démarrage-rapide) · [Architecture](#architecture) · [Documentation](#documentation) · [Roadmap](docs/05-roadmap-and-sprints.md)

**Gelyan** est un moteur e-commerce open-source haute performance, conçu en France **from scratch en Rust** (`Tokio` + `Axum` + `sqlx` 0.9 + **PostgreSQL 18+**) et accompagné d'un back-office d'administration et d'un storefront SSR modernes en **Angular v22**.

> **Statut** : **P0 `v0.3.1` terminée, P1 en cours (P1.1 → P1.4i livrés, P1.5a à P1.5d construits).** Après le socle P0 (moteur TVA EN 16931, Stripe et virement, storefront Kopang SSR, Admin Gelyan), la phase P1 a livré les produits configurables et swatches (P1.1), les expéditions et les factures / avoirs Factur-X immuables (P1.2), les e-mails transactionnels, la rétractation sans compte, les droits RGPD et les mentions légales (P1.3), puis les comptes clients, les points relais Mondial Relay et Chronopost, l'import CSV depuis Magento, les règles panier / codes promo, la recherche à facettes, les pages légales CMS versionnées avec informations vendeur, CGV publiées depuis l'Admin, éditeur ProseMirror, sitemap, robots.txt par boutique et formulaire de contact, les étiquettes transporteur depuis l'Admin et les réductions panier annoncées avec prix de référence sur 30 jours (P1.4a → P1.4i). **P1.4h est construit et passe sa recette locale sur faux serveurs ; sa recette réelle des transporteurs (R5e) est reportée en P1.7, avant toute activation des identifiants d’étiquettes en production.** Prochaines étapes : boutique démo (P1.5), sécurité de production (P1.6), puis recette réelle des transporteurs et activation des étiquettes (P1.7). Le détail par bloc est dans la section Documentation ci-dessous et sur le [poster de la roadmap](docs/roadmap-poster.html).
> **Avertissement juridique** : Gelyan est conçu autour des réglementations e-commerce françaises et européennes, mais ses auteurs ne sont pas juristes ni fiscalistes. Chaque marchand déployant Gelyan en production reste responsable de la validation juridique, fiscale et des obligations liées aux logiciels de caisse (*BOI-TVA-DECLA-30-10-30-20260325* — en particulier, Stripe est un Établissement de Monnaie Électronique et ne bénéficie **pas** automatiquement de la tolérance BOFiP § 35).

---

## Démarrage rapide

```bash
npm install
npm run dev -- --fresh
```

Prérequis : Rust 1.94+, PostgreSQL 18+, Meilisearch CE et Node.js 22+. Pour une première installation, suis le [guide natif](docs/development-setup.md) — sans Docker.

---

## Architecture

```text
Storefront Angular SSR  ─┐
Admin Angular Material  ─┼─► API Axum (Rust) ─► PostgreSQL 18+
Workers & CLI Rust      ─┘                    └► Meilisearch CE
```

---

## Objectifs de conception

- **Conçu en France pour la conformité FR / UE** : pensé dès le socle pour la TVA **EN 16931** (dont franchise art. 293 B et suivi OSS 10 000 €), la facturation **Factur-X (PDF/A-3 + XMP)**, le prix le plus bas sur 30 jours (Omnibus), la rétractation en 2 étapes sans connexion (*« Renoncer au contrat ici »* / *« Confirmer la rétractation »*, art. D221-5), le bouton légal art. L221-14, les champs GPSR et prix à l'unité de mesure, la garantie légale et le médiateur, les règles CNIL, le RGPD à deux vitesses + export des données (conservation 10 ans à compter de la clôture de l'exercice), la livraison en point relais et l'accessibilité RGAA / WCAG 2.1 AA.
- **Fiabilité & vitesse de Rust** : SQL vérifié à la compilation (`sqlx` + `time`/`jiff`, sans `chrono` non maintenu), zéro flottant pour l'argent (`rust_decimal`, arrondi commercial unique `MidpointAwayFromZero` et formatage exclusif via `Money::display()`), réservations atomiques anti-survente en ordre trié et passage de commande idempotent en 3 temps.
- **Infrastructure native sobre (zéro Docker)** : binaire Rust compilé + **PostgreSQL 18+** + **Meilisearch Community Edition** (binaire natif Rust, MIT) + serveur SSR Node pour le storefront.
- **API-First & Anti-Waterfall** : contrat OpenAPI 3.1 (`utoipa` 6) générant un SDK `fetch` agnostique (`packages/sdk-core`) et un SDK Angular v22 `httpResource` (`packages/sdk-angular`) via **Orval 8**, avec résolution complète d'une page boutique en **1 seul appel API sans cookie** (`GET /api/store/v1/resolve?path=...`).
- **Extensibilité Rust native** : composition statique par crates Cargo via un crate stable sans Axum (`gelyan-ext`) et **configuration déclarative des modules** rendue automatiquement dans l'Admin Angular v22.

---

Le mode démo impose un IBAN de virement fictif dans les variables d’environnement et les paramètres enregistrés. Le tableau de bord Admin regroupe les encaissements par devise. Le [parcours de test des ventes](docs/manual-testing/sprint-5b-lot-d.md) couvre les commandes à traiter, les exports CSV filtrés et les opérations de paiement. Le [parcours de test du catalogue](docs/manual-testing/sprint-5b-lot-e.md) couvre les vues filtrées, la fiche produit par sections, les déplacements de catégories et les attributs. Le [parcours de test de la configuration et de la fiscalité](docs/manual-testing/sprint-5b-lot-f.md) couvre la programmation des taux de TVA, les réglages par portée et la grille des tarifs de livraison.

## Stack technique

| Couche | Technologie |
| :--- | :--- |
| **Backend** | Rust · Tokio · Axum · `sqlx` 0.9 · `utoipa` 6 · `rust_decimal` · `time` + `jiff` |
| **Base de données** | PostgreSQL 18+ (`uuidv7()`, `WITHOUT OVERLAPS`, `JSONB`, `ltree`, `pg_trgm`) |
| **Recherche & Facettes** | **Meilisearch Community Edition** (binaire natif Rust, MIT) via `gelyan-search-meilisearch` |
| **Contrat SDK** | OpenAPI 3.1 → **Orval 8** (`packages/sdk-core` + `packages/sdk-angular`, TypeScript `~6.0`) |
| **Back-Office Admin** | Angular v22 · Angular Material & CDK v22 (MIT) · Tailwind CSS v4 · Vitest · thème provisoire **Gelyan Admin** |
| **Storefront (v1.0)** | Angular v22 SSR (`@angular/ssr`, hydratation complète + rejeu des événements) · Angular Material & CDK v22 · Tailwind CSS v4 · thème par défaut **Kopang « Granite »** |
| **Qualité** | Vitest · E2E Playwright + `@axe-core/playwright` (WCAG 2.1 AA, 375 et 1280 px) · `./scripts/check-all.sh` |

---

## Documentation

La documentation technique complète se trouve dans `docs/` (en anglais) :
- [01 — Vision, Périmètre v1.0 & Boutique de Démonstration](docs/01-vision-and-scope.md)
- [02 — Inventaire des fonctionnalités & Priorités (P0 → P4)](docs/02-feature-inventory-and-priorities.md)
- [03 — Architecture technique](docs/03-technical-architecture.md)
- [Notes de migration des SDK](docs/sdk-migration-notes.md)
- [Guide marchand — publier les pages et les CGV, vérifier le sitemap et traiter les messages](docs/consumer-operations.md#operate-the-legal-cms-and-contact-form) · [Recette P1.4g](docs/manual-testing/sprint-p1-4g.md)
- [Guide marchand — préparer et suivre les réductions panier annoncées](docs/consumer-operations.md#announced-cart-reductions-p14i) · [Recette P1.4i](docs/manual-testing/sprint-p1-4i.md)
- [04 — Modèle de données (PostgreSQL 18+)](docs/04-data-model.md)
- [05 — Feuille de route et plans de livraison](docs/05-roadmap-and-sprints.md)
- [Spécification — TVA EN 16931, Arrondis, Territorialité & Omnibus](docs/specs/vat-and-rounding.md)
- [Spécification — Checkout, Machine à États Commande & Paiements](docs/specs/checkout-and-payment-state-machine.md)
- [Design System Kopang « Granite »](docs/design/kopang/README.md) · [Refonte UX de l'Admin Gelyan](docs/design/gelyan-admin/README.md) · [Ressources tierces & licences](docs/third-party-assets.md)
- [Guide de mise en production](docs/production-deployment.md) — réglages du proxy HTTPS et contrôles (complété en P1.6)
- [Installation locale](docs/development-setup.md) (`npm run dev -- --fresh [--stripe-mock]`, `npm run test:e2e`) · [Recettes manuelles](docs/manual-testing/README.md)
- [Profils Cargo et espace disque des worktrees](docs/development-setup.md#cargo-profiles) (`./scripts/check-disk-usage.sh`).
- [Factures et avoirs Factur-X](docs/specs/invoicing-and-credit-memos.md) · `./scripts/check-facturx.sh` valide en PDF/A-3b et EN 16931 les sept fixtures et les factures / avoirs de vraies commandes remisées.
- [P1.3 — Rétractation, droits RGPD et emails transactionnels](docs/specs/withdrawal-privacy-and-transactional-emails.md) · [Sprints prévus](docs/05-roadmap-and-sprints.md#p13-delivery-plan) · [Comparaison avec Magento](docs/research/p1-3-magento.md) · [Intégration KulaMail](docs/specs/kulamail-integration.md). **P1.3a — emails transactionnels**, **P1.3b — rétractation sans compte et traitement marchand** et **P1.3c — droits RGPD (accès, portabilité et effacement vérifiés, archive restreinte, anonymisation à échéance)**. [Recette des e-mails](docs/manual-testing/sprint-p1-3a.md) · [recette de la rétractation](docs/manual-testing/sprint-p1-3b.md) · [recette des droits RGPD](docs/manual-testing/sprint-p1-3c.md) · [format de l’export](docs/specs/privacy-export-format.md).
- **P1.3d** ajoute la garantie européenne accessible, les mentions du vendeur et de confidentialité, le médiateur, le consentement par finalité et la vérification des prix publiés par variante. La migration 28 a introduit ces contrôles. Applique toutes les migrations et configure un seul vendeur en production. L’Admin suit les accusés de rétractation pendant les relances. Consulte le [guide marchand](docs/consumer-operations.md) et la [recette locale](docs/manual-testing/sprint-p1-3d.md). Pour ouvrir les ventes, renseigne les CGV et le médiateur compétent. En préproduction, `GELYAN_PREPRODUCTION=true` ferme les commandes.
- **P1.3e** ajoute une [connexion KulaMail](docs/consumer-operations.md#connect-kulamail) native et facultative : pièces jointes scellées, retours de livraison signés, chronologie par message et reprise par l’opérateur. SMTP reste le choix par défaut. Applique les migrations jusqu’à la 29. `npm run dev -- --kulamail-mock` permet de l’essayer sans compte ([recette locale](docs/manual-testing/sprint-p1-3e.md)). La [recette avec le vrai fournisseur](docs/manual-testing/sprint-p1-3e.md#k4--real-provider) (K4) a réussi le 13 décembre 2026. Chaque marchand connecte et teste encore son propre espace.
- **P1.4a** ajoute les comptes clients : confirmation de l’adresse e-mail, politique de mot de passe conforme à la CNIL avec délais progressifs, sessions `__Host-`, réinitialisation et changement d’adresse, carnet d’adresses, fusion du panier à la connexion, espace client avec factures scellées, page de suivi privée pour les commandes sans compte (`/suivi-commande`) et écran Admin *Clients*. Applique les migrations jusqu’à la 30 et renseigne `GELYAN_STOREFRONT_ORIGINS` ([guide marchand](docs/consumer-operations.md#customer-accounts-and-order-tracking-p14a), [recette locale](docs/manual-testing/sprint-p1-4a.md)).
- **P1.4b** ajoute la livraison en point relais et **Mondial Relay** (`gelyan-shipping-mondial-relay`, recherche/consultation SOAP API1, tranches de poids, cache 15 min, quotas par panier et IP, revérification avant commande avec tolérance 24 h en cas de panne, instantané figé partout où la commande apparaît et sélecteur accessible en liste sans carte ni requête externe du navigateur). Applique les migrations jusqu’à la 31 ; lance `npm run dev -- --mondial-relay-mock` pour tester en local sans identifiants marchands ([guide marchand](docs/consumer-operations.md#pick-up-point-delivery-and-mondial-relay-p14b), [recette locale](docs/manual-testing/sprint-p1-4b.md)).
- **P1.4c** ajoute **Chronopost Pickup** (`gelyan-shipping-chronopost`) à côté de Mondial Relay : recherche et consultation de points, tranches de poids jusqu’à 20 kg, code produit du contrat et test de connexion dans l’Admin. Le mode se masque tout seul quand le compte manque ou est refusé. Aucune migration. Lance `npm run dev -- --mondial-relay-mock --chronopost-mock` pour essayer les deux transporteurs sans compte ([guide marchand](docs/consumer-operations.md#chronopost-pickup-p14c), [recette locale](docs/manual-testing/sprint-p1-4c.md)). La vérification avec le vrai service Chronopost reste à faire.
- **P1.4d** importe les produits depuis un **export produits CSV de Magento 2.4**, avec un ZIP facultatif du dossier d’images : quatre étapes dans l’Admin (*Fichiers → Correspondances → Vérification → Import*), correspondances mémorisées, vérification à blanc avec aperçu des prix et rapport en français (à l’écran et en CSV), traitement par lots en arrière-plan avec reprise, et réimport sans doublon. Les descriptions produit passent désormais par un seul nettoyeur HTML. Applique les migrations jusqu’à la 32 et garde `GELYAN_CATALOG_IMPORT_DIR` hors du dossier des médias ([spécification](docs/specs/product-csv-import.md), [guide marchand](docs/consumer-operations.md#import-products-from-magento-p14d), [parcours de test local](docs/manual-testing/sprint-p1-4d.md)).
- **P1.4e** ajoute les **règles panier et codes promo** : conditions typées, quatre actions (`percent`, `fixed_per_item`, `fixed_cart`, `free_shipping`), calcul exact au centime par-dessus `vat-and-rounding.md` §7.1, réductions publiques annoncées refusées jusqu’à P1.4i, génération asynchrone par lots (jusqu’à 100 000 codes, CSPRNG, export CSV protégé contre l’injection de formules), saisie de code en boutique sans énumération avec limiteur anti-essais (`10/panier/h`, `30/IP/h`), comptage atomique sans interblocage dans PlaceOrder avec restitution exactement une fois en cas d’annulation ou d’expiration, remises de ligne EN 16931 BG-27 dans Factur-X (fixture `07-coupon-discount`) et écran Admin **Marketing › Règles panier** avec simulation en lecture seule. Applique les migrations jusqu’à la 33 ([spécification](docs/specs/cart-price-rules-and-coupons.md), [guide marchand](docs/consumer-operations.md#cart-price-rules-and-coupon-codes-p14e), [recette locale](docs/manual-testing/sprint-p1-4e.md)).
- **P1.4f** ajoute la **page de recherche et la navigation à facettes** sur Meilisearch CE : page de résultats `/recherche` et pages catégorie filtrées dont l’état tient dans l’URL en français (`?color=noir,gris-granit&prix=2000-6000&tri=prix-croissant`), compteurs disjonctifs calculés en une seule multi-recherche, bornes de prix en unités mineures avec libellés `Money::display()`, interrupteur *En stock uniquement*, dialogue de filtres CDK sous 768 px, règles `noindex, follow` et canonique, et repli SQL (sans filtres) des pages catégorie quand la recherche est indisponible (`503 search_unavailable` côté recherche). Pour un produit configurable, une même variante active doit satisfaire tous les filtres, prix et stock compris. L’Admin gagne les réglages de filtre par attribut (catégorie, recherche, position) et l’écran **Catalogue › Recherche** (synonymes, synonymes à sens unique, mots vides, état de la réindexation). Applique les migrations jusqu’à la 35 ([spécification](docs/specs/storefront-search-and-facets.md), [guide marchand](docs/consumer-operations.md#search-and-filters-p14f), [recette locale](docs/manual-testing/sprint-p1-4f.md)).
- **P1.4g** ajoute les **pages légales CMS versionnées** qui conservent les blocs générés de P1.3d et le texte riche nettoyé du commerçant, les pages libres avec alias 301 automatique, l’écran Admin **Configuration › Informations légales** avec alertes sur le tableau de bord, les CGV publiées depuis l’Admin dans `contract_documents` (la variable `GELYAN_TERMS_VERSION` reste prioritaire, Admin en lecture seule et `409 terms_managed_by_deployment`), l’éditeur ProseMirror, le **job de sitemap** et le `robots.txt` par boutique, et le **formulaire de contact** avec e-mail Reply-To par l’outbox, conservation, export et effacement RGPD. Applique les migrations jusqu’à la 36 ([spécification](docs/specs/legal-cms-sitemap-and-contact.md), [guide marchand](docs/consumer-operations.md), [recette locale](docs/manual-testing/sprint-p1-4g.md)).
- **P1.4h** ajoute les **étiquettes transporteur générées depuis l’Admin** : Mondial Relay API2 (sandbox ou production choisie par le serveur) et Chronopost `ShippingServiceWS`, appelés hors de toute transaction SQL, avec une machine à états explicite `requested → created | failed | uncertain` et `voided`, un marqueur de tentative durable et aucune relance automatique d’une étiquette incertaine, une relance et une annulation confirmées et auditées par l’opérateur (service `TrackingServiceWS` Chronopost ou confirmation portail), un stockage privé du PDF avec vérification SHA-256 au téléchargement, le numéro de colis comme numéro de suivi P1.2 et un lien de suivi fiable dans l’e-mail d’expédition, la génération par expédition et en groupe, les réglages et l’état de préparation des étiquettes, la conservation des fichiers 90 jours et l’effacement immédiat. Applique la migration 37 et exporte les noms des variables d’identifiants d’étiquette listés dans `.env.example` ([spécification §11](docs/specs/pickup-point-carriers.md#11-implementation-notes-p14h), [guide marchand](docs/consumer-operations.md#carrier-labels-p14h), [recette locale](docs/manual-testing/sprint-p1-4h.md)). R5a–R5d passent sur faux serveurs locaux ; R5e (étiquette Mondial Relay API2 sandbox réelle + étiquette/annulation Chronopost) est reportée en P1.7 et doit passer avant d’activer les identifiants d’étiquettes réels en production.
- **P1.4i** ajoute les **réductions panier annoncées** (migration 38) : codes publics et règles automatiques sur les produits partent d’un prix de référence sur 30 jours figé, qui tient compte des prix panier antérieurs, enregistré par produit, groupe de clients et destination grâce à un historique transactionnel des prix et à un projecteur en arrière-plan dans `gelyan-server`. Le panier, le paiement, la commande, la facture et l’export RGPD (format 2.6) affichent la référence ; l’Admin classe chaque règle, confirme la publication, liste les références par produit et suspend pour vérification les anciennes règles incompatibles. Le devis est figé au paiement (`pricing_revision`, `409 cart_changed`). Voir les [notes d’implémentation](docs/specs/cart-announced-reductions-implementation.md) et la [recette](docs/manual-testing/sprint-p1-4i.md).
- **P1.5a** ajoute le **contenu de la boutique modifiable par le marchand** (migrations 39 et 40) : le menu principal vient des catégories, l’accueil (`GET /api/store/v1/home`) a trois dispositions et quatre sections modifiées dans **Contenu › Page d’accueil** avec contrôle de révision, les catégories reçoivent une image, les produits des liens « À porter avec », une photo par couleur sert à toutes les tailles, les photos tiennent dans 1600 × 2000 et un prix peut s’afficher à la paire. Voir la [spécification](docs/specs/demo-storefront.md) et la [recette](docs/manual-testing/sprint-p1-5a.md).
- **P1.5b** affiche ce contenu sur la **boutique** : l’en-tête, le menu mobile, le pied de page et la page 404 lisent le menu du marchand, les sous-catégories s’ouvrent au clavier, l’accueil affiche ses quatre sections dès le serveur dans les trois dispositions, et la fiche produit montre « À porter avec ». `featured_products` quitte `/bootstrap` (voir les [notes de migration des SDK](docs/sdk-migration-notes.md)). Voir la [recette](docs/manual-testing/sprint-p1-5b.md).
- **P1.5c** remplit la **boutique de démonstration Kopang** : `gelyan-cli demo install` écrit dans une base vide 100 produits, 598 variantes, des promotions avec leur preuve sur 30 jours, un coupon, trois pages et l’accueil, et télécharge ses photos une seule fois ; il fonctionne aussi sans réseau, avec des photos déjà prêtes (`--photos <dossier ou pack>`) ou sans (`--without-photos`). `demo check-photos` et `demo pack-photos` préparent le pack de photos, publié sous [`demo-assets-v1`](https://github.com/PierreBultez/gelyan/releases/tag/demo-assets-v1). Aucune migration. Voir la [spécification](docs/specs/demo-storefront.md) et la [recette](docs/manual-testing/sprint-p1-5c.md).
- **P1.5d** termine la **boutique de démonstration** page par page à 375 et 1280 px : composition et entretien, guide des tailles, suivi de commande avec photos et étapes, pages légales avec un menu latéral, titres et image de partage choisie par le marchand (migration 41, qui étend seulement une protection existante). Un mode de livraison choisi pendant l’enregistrement de l’adresse n’est plus perdu. Playwright et axe couvrent chaque page, et `node scripts/measure-web-vitals.mjs` mesure LCP et CLS. Voir la [spécification](docs/specs/demo-storefront.md#7-theme-finish) et la [recette](docs/manual-testing/sprint-p1-5d.md).
- [Rôle PostgreSQL RGPD et restauration des effacements](docs/development-setup.md#restore-privacy-erasure-after-a-backup).
- [sources.md](sources.md) — Sources publiques approuvées (méthode Clean Room).
- [AGENTS.md](AGENTS.md) — Directives agnostiques et méthode Clean Room.

---

## Licence

Double licence open-source **`MIT OR Apache-2.0`** (`LICENSE-MIT` et `LICENSE-APACHE` intégrés au Sprint 0).

---

<p align="center"><sub>Gelyan · un moteur Rust natif pour les règles françaises et européennes · Zéro Docker</sub></p>
