# Per-stack implementation

Main entry: [SKILL.md](../SKILL.md). Cards in the effect library ([patterns.md](patterns.md)) default to CSS/JS; when moving to another stack the values stay the same and only the syntax changes. Non-web platforms cannot use `motion_check.mjs`; record the screen and look frame by frame instead.

## Contents

- [Native CSS/JS](#native-cssjs)
- [Tailwind](#tailwind)
- [React (Motion)](#react-motion)
- [Vue](#vue)
- [Svelte](#svelte)
- [GSAP](#gsap)
- [React Native](#react-native)
- [SwiftUI](#swiftui)
- [UIKit](#uikit)
- [Jetpack Compose](#jetpack-compose)
- [Flutter](#flutter)
- [Haptics and sound](#haptics-and-sound)

## Native CSS/JS

1. **Where feel variables go**: run `node scripts/spring.mjs --tokens --format css` and put the `:root` variables in the global style entry (e.g. `styles/tokens.css` or `app.css`).
2. **Enter and exit**: no hard switch with `display: none`; persistent nodes use `visibility` + `opacity` + `translate/scale`, unmounted nodes use `@starting-style` or `el.animate()` and `remove()` after it finishes.
   ```css
   .pop { opacity: 0; scale: 0.96; translate: 0 -4px; visibility: hidden; transition: opacity 130ms var(--ease-exit), scale 130ms var(--ease-exit), translate 130ms var(--ease-exit), visibility 0s 130ms; }
   .pop[data-open="true"] { opacity: 1; scale: 1; translate: 0 0; visibility: visible; transition: opacity 200ms var(--ease-out), scale var(--spring-glide-duration) var(--spring-glide), translate var(--spring-glide-duration) var(--spring-glide); }
   ```
3. **Shared element / one take**: same-page state switches use `document.startViewTransition()`, with paired elements sharing one `view-transition-name`.
   ```js
   card.style.viewTransitionName = 'hero-card';
   document.startViewTransition(() => openDetail(card.dataset.id));
   ```
4. **How to read reduced motion**: CSS removes translate and scale with `@media (prefers-reduced-motion: reduce)`; JS reads `matchMedia('(prefers-reduced-motion: reduce)').matches`.
   ```js
   const reduced = matchMedia('(prefers-reduced-motion: reduce)').matches;
   ```

## Tailwind

1. **Where feel variables go**: run `node scripts/spring.mjs --tokens --format tailwind`; v4 goes into the `@theme` block of global CSS, v3 into `theme.extend.transitionTimingFunction` of `tailwind.config.js`.
   ```css
   @theme {
     --ease-spring-snap: linear(0, 0.0543, 0.1756, 0.3201, 0.4626, 0.59, 0.697, 0.7828, 0.8491, 0.8987, 0.9346, 0.9598, 0.977, 0.9883, 1);
     --ease-out: cubic-bezier(0.23, 1, 0.32, 1);
     --ease-exit: cubic-bezier(0.55, 0, 1, 0.45);
   }
   ```
2. **Enter and exit**: list only the properties that change (no `transition-all`); write separate durations and curves for enter and exit.
   ```html
   <div class="origin-top-left data-[open=true]:opacity-100 data-[open=true]:scale-100 data-[open=true]:translate-y-0 data-[open=true]:duration-200 data-[open=true]:ease-out opacity-0 scale-96 -translate-y-1 transition-[opacity,scale,translate] duration-[130ms] ease-exit"></div>
   ```
3. **Shared element / one take**: bind `[view-transition-name:card-thumb]` to the paired nodes and wrap the switch callback in `document.startViewTransition()`.
   ```html
   <img class="[view-transition-name:product-hero] rounded-xl" src="/cover.jpg" alt="" />
   ```
4. **How to read reduced motion**: add `motion-reduce:transition-none motion-reduce:transform-none` directly, or keep only the opacity transition with `motion-reduce:transition-opacity`.
   ```html
   <button class="active:scale-97 transition-[scale] ease-spring-snap duration-[229ms] motion-reduce:scale-100 motion-reduce:transition-none">Save</button>
   ```

## React (Motion)

1. **Where feel variables go**: run `node scripts/spring.mjs --tokens --format motion`, save to `src/lib/motion.ts` exporting `springs` and `easings`. Copy the stiffness and damping as output; do not rewrite them as `visualDuration` + `bounce`: Motion converts `visualDuration` its own way, and the same numbers come out slower than on other stacks.
   ```ts
   export const springs = {
     snap: { type: "spring" as const, stiffness: 503.6, damping: 39.49, mass: 1 },
     glide: { type: "spring" as const, stiffness: 223.8, damping: 29.92, mass: 1 },
   };
   ```
2. **Enter and exit**: wrap conditionally rendered nodes in `<AnimatePresence>`, and set a shorter accelerating transition separately in `exit`.
   ```tsx
   <AnimatePresence>
     {open && (
       <motion.div
         initial={{ opacity: 0, scale: 0.96, y: -4 }}
         animate={{ opacity: 1, scale: 1, y: 0, transition: springs.glide }}
         exit={{ opacity: 0, scale: 0.96, y: -4, transition: { duration: 0.13, ease: [0.55, 0, 1, 0.45] } }}
       />
     )}
   </AnimatePresence>
   ```
3. **Shared element / one take**: give both components the same `layoutId`, with `transition={springs.snap}` (small sliders) or `springs.flow` (card expansion).
   ```tsx
   {selected && <motion.span layoutId="tab-pill" className="pill" transition={springs.snap} />}
   ```
4. **How to read reduced motion**: wrap the top level in `<MotionConfig reducedMotion="user">`, or call `useReducedMotion()` in a component to zero translate and scale.
   ```tsx
   const reduced = useReducedMotion();
   ```

## Vue

1. **Where feel variables go**: run `node scripts/spring.mjs --tokens --format css`, write it into `src/assets/tokens.css` and import it in `main.ts`.
2. **Enter and exit**: use the built-in `<Transition>`, splitting enter (`*-enter-active`) and leave (`*-leave-active`) into two sets of curves and durations.
   ```vue
   <Transition name="pop">
     <div v-if="open" class="panel" />
   </Transition>
   <style scoped>
   .pop-enter-active { transition: opacity 200ms var(--ease-out), transform var(--spring-glide-duration) var(--spring-glide); }
   .pop-leave-active { transition: opacity 130ms var(--ease-exit), transform 130ms var(--ease-exit); }
   .pop-enter-from, .pop-leave-to { opacity: 0; transform: translateY(-4px) scale(0.96); }
   </style>
   ```
3. **Shared element / one take**: reorder within a list with `<TransitionGroup>`, hanging `--spring-glide` on `*-move`; for cross-view switches wrap `document.startViewTransition()` in `router.beforeResolve`.
   ```css
   .list-move { transition: transform var(--spring-glide-duration) var(--spring-glide); }
   ```
4. **How to read reduced motion**: CSS uses `@media (prefers-reduced-motion: reduce)`; scripts use `usePreferredReducedMotion()` (VueUse) or `matchMedia`.
   ```ts
   const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
   ```

## Svelte

1. **Where feel variables go**: run `node scripts/spring.mjs --tokens --format css` into `src/app.css`; with `svelte/motion`, store the presets' `stiffness/damping` in `src/lib/springs.ts`.
2. **Enter and exit**: split enter and exit into `in:` and `out:`; exit duration is 60–70% of enter.
   ```svelte
   {#if open}
     <div in:fly={{ y: -4, duration: 200 }} out:fly={{ y: -4, duration: 130 }} />
   {/if}
   ```
3. **Shared element / one take**: pair `in:receive` and `out:send` with `crossfade` from `svelte/transition`, or call the View Transitions API directly.
   ```svelte
   <div in:receive={{ key: item.id }} out:send={{ key: item.id }} />
   ```
4. **How to read reduced motion**: read `matchMedia('(prefers-reduced-motion: reduce)')`; when on, set the travel parameters of `fly/scale` to `0` and keep only `fade`.
   ```ts
   export const reduced = typeof window !== 'undefined' && matchMedia('(prefers-reduced-motion: reduce)').matches;
   ```

## GSAP

1. **Where feel variables go**: run `node scripts/spring.mjs --tokens --format gsap`, write the sample points and `CustomEase.create(...)` into `src/lib/gsap-springs.ts` (needs `gsap/CustomEase` registered; without the plugin use a CSS `linear()` transition).
   ```ts
   import gsap from "gsap";
   import { CustomEase } from "gsap/CustomEase";
   gsap.registerPlugin(CustomEase);
   ```
2. **Enter and exit**: enter with `spring-glide`, exit with `power2.in` and a shorter duration; set `overwrite: "auto"` first so it can be interrupted midway.
   ```ts
   gsap.to(panel, { autoAlpha: open ? 1 : 0, y: open ? 0 : -4, scale: open ? 1 : 0.96, duration: open ? 0.497 : 0.13, ease: open ? "spring-glide" : "power2.in", overwrite: "auto" });
   ```
3. **Shared element / one take**: with `gsap/Flip`, first `Flip.getState(targets)`, change the DOM, then `Flip.from(state, { duration: 0.497, ease: "spring-glide" })`.
   ```ts
   const state = Flip.getState(".card");
   mountDetail();
   Flip.from(state, { duration: 0.497, ease: "spring-glide" });
   ```
4. **How to read reduced motion**: use `gsap.matchMedia()` to split normal and `reduce` branches.
   ```ts
   gsap.matchMedia().add("(prefers-reduced-motion: reduce)", () => { gsap.globalTimeline.timeScale(1000); });
   ```

## React Native

1. **Where feel variables go**: run `node scripts/spring.mjs --tokens --format reanimated`, write it into `src/theme/springs.ts` for `react-native-reanimated`.
   ```ts
   export const springs = {
     snap: { stiffness: 503.6, damping: 39.49, mass: 1 },
     glide: { stiffness: 223.8, damping: 29.92, mass: 1 },
   };
   ```
2. **Enter and exit**: use Reanimated's `entering` and `exiting` layout animations; enter takes spring parameters, exit a shorter `Easing.in`.
   ```tsx
   <Animated.View
     entering={FadeInDown.springify().stiffness(223.8).damping(29.92)}
     exiting={FadeOutUp.duration(130)}
   />
   ```
3. **Shared element / one take**: same-screen reordering uses `Layout.springify().stiffness(503.6).damping(39.49)`; cross-screen uses `sharedTransitionTag`.
   ```tsx
   <Animated.Image sharedTransitionTag={`cover-${id}`} source={uri} />
   ```
4. **How to read reduced motion**: use Reanimated's `useReducedMotion()` or `ReducedMotionConfig`.
   ```tsx
   const reduced = useReducedMotion();
   ```

## SwiftUI

1. **Where feel variables go**: run `node scripts/spring.mjs --tokens --format swiftui`, write it into `extension Animation` in `Theme/Springs.swift`.
   ```swift
   extension Animation {
     static let springSnap = Animation.spring(duration: 0.28, bounce: 0.12)
     static let springGlide = Animation.spring(duration: 0.42, bounce: 0)
   }
   ```
2. **Enter and exit**: use `.transition(.asymmetric(insertion:removal:))`, enter with `.springGlide`, exit with `.easeIn(duration: 0.13)`.
   ```swift
   if isOpen {
     PanelView()
       .transition(.asymmetric(
         insertion: .opacity.combined(with: .scale(scale: 0.96, anchor: .top)),
         removal: .opacity
       ))
   }
   ```
3. **Shared element / one take**: use `@Namespace` with `.matchedGeometryEffect(id:in:)`, switching state inside `withAnimation(.springFlow)`.
   ```swift
   RoundedRectangle(cornerRadius: 8)
     .matchedGeometryEffect(id: "tab", in: ns)
   ```
4. **How to read reduced motion**: read `@Environment(\.accessibilityReduceMotion) private var reduceMotion`; when on keep only `.opacity` or pass `nil`.
   ```swift
   withAnimation(reduceMotion ? .linear(duration: 0.12) : .springSnap) { isSelected.toggle() }
   ```

## UIKit

1. **Where feel variables go**: run `node scripts/spring.mjs --tokens --format uikit`, write it into the `enum Springs` factory methods in `Theme/Springs.swift`.
   ```swift
   let animator = UIViewPropertyAnimator(
     duration: 0.28,
     timingParameters: UISpringTimingParameters(dampingRatio: 0.88, initialVelocity: .zero)
   )
   ```
2. **Enter and exit**: on enter first set `alpha = 0` and `transform = CGAffineTransform(scaleX: 0.96, y: 0.96)`, then push back to `.identity` with `Springs.glide()`; exit with a `0.13s` `.curveEaseIn`.
   ```swift
   let anim = Springs.glide()
   anim.addAnimations { panel.alpha = 1; panel.transform = .identity }
   anim.startAnimation()
   ```
3. **Shared element / one take**: custom `UIViewControllerAnimatedTransitioning`, interpolating the source view's frame to the target frame with `Springs.flow()` in `transitionContext.containerView` (iOS 18+ can use `UIViewController.Transition.zoom` directly).
   ```swift
   detailVC.preferredTransition = .zoom { _ in sourceCell }
   ```
4. **How to read reduced motion**: read `UIAccessibility.isReduceMotionEnabled`; when `true`, do not change `transform`, only a short fade.
   ```swift
   if UIAccessibility.isReduceMotionEnabled { panel.transform = .identity }
   ```

## Jetpack Compose

1. **Where feel variables go**: run `node scripts/spring.mjs --tokens --format compose`, write it into `object Springs` in `ui/theme/Springs.kt`.
   ```kotlin
   object Springs {
     fun <T> snap(): SpringSpec<T> = spring(dampingRatio = 0.88f, stiffness = 503.6f)
     fun <T> glide(): SpringSpec<T> = spring(dampingRatio = 1f, stiffness = 223.8f)
   }
   ```
2. **Enter and exit**: use `AnimatedVisibility`, `enter` with `Springs.glide()`, `exit` with a `130ms` `FastOutLinearInEasing`.
   ```kotlin
   AnimatedVisibility(
     visible = open,
     enter = fadeIn(tween(200)) + scaleIn(Springs.glide(), initialScale = 0.96f),
     exit = fadeOut(tween(130, easing = FastOutLinearInEasing)) + scaleOut(tween(130), targetScale = 0.96f)
   ) { Panel() }
   ```
3. **Shared element / one take**: wrap the outside in `SharedTransitionLayout` and add `Modifier.sharedElement(rememberSharedContentState(key), animatedVisibilityScope, boundsTransform = { _, _ -> Springs.flow() })` to paired components.
   ```kotlin
   Modifier.sharedBounds(rememberSharedContentState("card-$id"), animatedVisibilityScope)
   ```
4. **How to read reduced motion**: read the system `Settings.Global.ANIMATOR_DURATION_SCALE` (or the animation scale from `LocalContext`); when `0f`, only switch state, no movement.
   ```kotlin
   val scale = Settings.Global.getFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
   ```

## Flutter

1. **Where feel variables go**: run `node scripts/spring.mjs --tokens --format flutter`, write it into `class Springs` in `lib/theme/springs.dart`.
   ```dart
   class Springs {
     static const snap = SpringDescription(mass: 1, stiffness: 503.6, damping: 39.49);
     static const glide = SpringDescription(mass: 1, stiffness: 223.8, damping: 29.92);
   }
   ```
2. **Enter and exit**: use `AnimatedSwitcher` (set `switchInCurve: Curves.easeOutCubic`, `switchOutCurve: Curves.easeInCubic`, `reverseDuration: Duration(milliseconds: 130)`), or `AnimationController.animateWith(SpringSimulation(Springs.glide, 0, 1, 0))`.
   ```dart
   AnimatedSwitcher(
     duration: const Duration(milliseconds: 220),
     reverseDuration: const Duration(milliseconds: 130),
     transitionBuilder: (child, anim) => FadeTransition(opacity: anim, child: ScaleTransition(scale: Tween(begin: 0.96, end: 1.0).animate(anim), child: child)),
     child: isOpen ? const Panel(key: ValueKey('open')) : const SizedBox.shrink(),
   )
   ```
3. **Shared element / one take**: across routes use `Hero(tag: 'item-$id', child: ...)`; same-page slider moves use `AnimatedAlign` or drive the movement with `SpringSimulation`.
   ```dart
   Hero(tag: 'card-${item.id}', child: CardThumb(item: item))
   ```
4. **How to read reduced motion**: read `MediaQuery.disableAnimationsOf(context)`; when `true`, jump straight to the end value.
   ```dart
   final reduced = MediaQuery.disableAnimationsOf(context);
   ```

## Haptics and sound

Haptics and sound are the physical extension of visual motion; they must fire in the same frame as the visual change (e.g. the moment a toggle crosses its threshold, a long press fills its ring, a check-in lands), never lagging.

### Haptics

| Platform | API and levels | Compatibility and fallback |
| --- | --- | --- |
| Web | `navigator.vibrate?.(10)` (light tap `8–12ms`; error double tap `[12, 40, 18]`) | Most iOS Safari and WebViews do not support `navigator.vibrate`; check with `typeof navigator.vibrate === "function"` or optional chaining before calling and degrade silently; never throw or block visual feedback |
| iOS (SwiftUI) | `.sensoryFeedback(.impact(weight: .light), trigger: isOn)`, `.sensoryFeedback(.success, trigger: isDone)` | Native modifier on iOS 17+; older systems fall back to the UIKit generators |
| iOS (UIKit) | `UIImpactFeedbackGenerator(style: .light)`, `UISelectionFeedbackGenerator`, `UINotificationFeedbackGenerator` | Call `.prepare()` when the gesture starts to wake the linear motor, call `.impactOccurred()` the instant the threshold is crossed |
| Android | `view.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)` (or `CONFIRM` / `REJECT`); Compose uses `LocalHapticFeedback.current.performHapticFeedback(HapticFeedbackType.TextHandleMove)` | Respect the system haptics switch; never request the `VIBRATE` permission to replace fine haptic constants with long motor buzzes |
| Flutter | `HapticFeedback.lightImpact()`, `HapticFeedback.selectionClick()`, `HapticFeedback.mediumImpact()` | Mapped automatically to system linear-motor feedback on iOS and Android |

```js
// Safe web haptics: skip silently where iOS does not support it
export function haptic(pattern = 10) {
  if (typeof navigator !== "undefined" && typeof navigator.vibrate === "function") {
    try { navigator.vibrate(pattern); } catch {}
  }
}
```

### Sound

1. **Off by default**: web pages and productivity tools are muted by default; enable only when the user explicitly turns on a sound switch (or in scenes that clearly need sound, such as gamification, instruments or check-ins), with an entry to turn it off any time.
2. **Play only after a user action**: must fire inside user-gesture callbacks such as `click`, `pointerdown` or `keydown`; never sound automatically on first-screen load, scrolling into view or background polling updates.
3. **Restrained volume, short and clean**: interface feedback sounds last `20–80ms`, gain at most `0.12–0.15`, like a wooden clip or a light paper tap, never a shrill high-frequency electronic beep; also silent when the system has "reduce motion" on or is in silent mode.
