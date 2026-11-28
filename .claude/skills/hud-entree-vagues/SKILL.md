---
name: hud-entree-vagues
description: Réinstaller l'animation d'entrée d'Alfred mise de côté le 28/11/2026 (rond de lumière noir et blanc, vagues ondulantes à liseré violet, vaguelettes, déformation de l'écran par capture ScreenCaptureKit). À utiliser quand Monsieur demande de « remettre l'animation des vagues », « l'entrée avec le rond », « la déformation de l'écran » ou de refaire une animation d'entrée du HUD dans ce style.
---

# Entrée d'Alfred « Houle » (mise de côté)

Animation du HUD d'Akastan (GPUI, Rust), validée par étapes avec Monsieur puis remplacée par l'onde audio. Le code
complet est dans `code/` ; il compilait et passait ses tests le 28/11/2026 (gpui-kit 0.10, gpui-pre 0.3.12).

## Ce qu'elle fait

1. **Ouverture** (`AKASTAN_ENTREE`, défaut `rond`) : un éclat de lumière réaliste au centre (cœur blanc, halo en
   dégradé doux de 14 couches, aberration violette/rose à peine visible, traînée de lentille anamorphique effilée),
   qui s'ouvre, s'intensifie puis se referme en libérant la vague. Variantes gardées : `faille` (fente horizontale en
   amande), `implosion` (stries qui foncent vers le centre), `rien`.
2. **Vagues** : trois fronts au corps épais (traits emboîtés en cloche, creux d'encre lisible sur fond blanc,
   sillage), qui **ondulent** (trois harmoniques qui roulent autour de l'anneau, amplitude croissante avec le rayon),
   **liseré violet** fin devant chaque crête, lobes de teinte, deux **vaguelettes** derrière la crête principale.
   Monsieur a jugé les ondes « parfaites » : ne pas changer leur profil sans demande.
3. **Teinte** : noir et blanc par défaut (`hue()` ramène chaque couleur à sa luminosité), `AKASTAN_TEINTE=couleur`
   pour la version ion/violet/rose.
4. **Vitesse** : `SPEED = 1.5` (horloge réelle 1,5 fois plus rapide que les durées d'animation).
5. **Déformation de l'écran** (`capture.rs`) : à l'arrivée, une capture ScreenCaptureKit de l'écran principal (sans
   les fenêtres d'Akastan) ; sous chaque front, l'écran est redessiné par tuiles de 20 px décalées radialement
   (dérivée d'une cloche autour de la crête, `bend()`), via `window.paint_image(tile, image_bounds décalé, …)`. La
   capture est effacée à la fin. Coût : permission « Enregistrement de l'écran », ~60 Mo de mémoire le temps de
   l'animation, quelques milliers de tuiles par image pendant ~1 s. Jamais validée visuellement par Monsieur.
6. **Cartes** : chaque plaque se pose quand le front l'atteint (`progress`, `fade`, `rim`, `offset`, `draw`) ; la
   lumière traverse leur verre en bandes d'arc limitées à leur secteur (`paint_card`). `arrive.rs` = la fonction
   `arrive_impl` de `hud_view.rs` qui s'en sert (arête qui s'allume, filament de contact).

## Réinstaller

1. Copier `code/fx.rs` et `code/capture.rs` dans `core/crates/akastan-ui/src/` ; `mod capture;` dans `lib.rs`.
2. Dépendances macOS de `akastan-ui` : voir `code/deps.txt` (objc2-screen-capture-kit, objc2-core-graphics,
   objc2-foundation, block2, image).
3. Dans `hud_view.rs` : remettre `arrive_impl` (`code/arrive.rs`) et, dans `render`, quand Alfred est actif :
   `d.child(crate::fx::world_open(self.appeared))` avant la pastille.
4. `fx::mark_arrival()` + `appeared += 1` quand la présence passe de `Idle` à actif (déjà dans `lib.rs`).
5. `cargo test -p akastan-ui`, puis la démo : `target/release/akastan --demo` (menu Alfred → « Rejouer la démo »).

## Historique des choix (pour ne pas refaire les erreurs)

- Rejetés : point lumineux simple ; réacteur Jarvis à graduations (« fait horloge ») ; implosion seule ; trou noir à
  cœur vide ; étoile à aigrettes ; supernova ; trou noir avec accrétion (« halo de 2010 »).
- Retenus : la faille, puis le rond avec la même animation, puis plus réaliste, noir et blanc, ×1,5.
