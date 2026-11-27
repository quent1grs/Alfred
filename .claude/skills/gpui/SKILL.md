---
name: gpui
description: Bonnes pratiques, gestion des entités, cycle de vie async et rendu pour le framework Rust GPUI (Zed). À utiliser lors de la création ou du débogage d'interfaces GPUI.
---

# Guide GPUI (Rust)

## Gestion d'état & Entités
- Toujours appeler `cx.notify()` après une mutation qui doit déclencher un re-rendu (`Render::render`).
- Utiliser `WeakEntity<T>` pour toute référence parent/enfant inverse afin d'éviter les fuites mémoire par cycle.
- Ne jamais imbriquer deux appels `.update()` sur la même `Entity` (provoque un panic `already mutably borrowed`).

## Asynchrone & Tâches
- Une `gpui::Task` est annulée dès qu'elle est droppée : la stocker dans un champ de struct ou appeler `.detach()`.
- Utiliser `cx.spawn(|this, mut cx| async move { ... })` avec un `WeakEntity` (`this`) et gérer proprement le retour `Result` si la vue a été détruite.

## Performance & UI
- Privilégier `SharedString` (`Into<SharedString>`) plutôt que `String` cloné à chaque frame dans `render()`.
- Préférer `cargo check --message-format=short` pour valider les types et emprunts rapidement.
