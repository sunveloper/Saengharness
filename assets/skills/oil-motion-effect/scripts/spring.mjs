#!/usr/bin/env node
// Converts spring feel into code you can paste directly for each stack (CSS linear(), Tailwind, Motion, React Spring, Reanimated, GSAP, SwiftUI, UIKit, Jetpack Compose, Flutter).
// Usage:
//   node scripts/spring.mjs snap [--format <name>]
//   node scripts/spring.mjs --response 0.3 --bounce 0.1 [--format <name>]
//   node scripts/spring.mjs --stiffness 380 --damping 30 [--mass 1] [--format <name>]
//   node scripts/spring.mjs --tokens [--format <name>]
//   add --json for machine-readable output
// response: seconds for one undamped oscillation, smaller is faster; bounce: 0 no overshoot, 0.3 clear rebound.

import { pathToFileURL } from "node:url";

export const PRESETS = {
  snap: { response: 0.28, bounce: 0.12, use: "toggles, selection sliders, checks, small controls changing place" },
  glide: { response: 0.42, bounce: 0, use: "panels, drawers, expand/collapse" },
  flow: { response: 0.5, bounce: 0, use: "view switches, large movements, first-screen hero" },
  pop: { response: 0.32, bounce: 0.32, use: "small things only: badges, likes, success marks" },
};

// Where springs are not used: press gives feedback at once, exit uses an accelerating curve.
export const EASINGS = {
  out: "cubic-bezier(0.23, 1, 0.32, 1)",
  "in-out": "cubic-bezier(0.77, 0, 0.175, 1)",
  exit: "cubic-bezier(0.55, 0, 1, 0.45)",
};

export const FORMATS = [
  "css",
  "tailwind",
  "motion",
  "react-spring",
  "reanimated",
  "gsap",
  "swiftui",
  "uikit",
  "compose",
  "flutter",
];

const SETTLE = 0.005; // done once displacement stays within 0.5% of the end

export function fromPhysics({ stiffness, damping, mass = 1 }) {
  const omega = Math.sqrt(stiffness / mass);
  const zeta = damping / (2 * Math.sqrt(stiffness * mass));
  return { response: (2 * Math.PI) / omega, bounce: Math.max(0, 1 - zeta) };
}

export function spring({ response, bounce = 0 }) {
  if (!(response > 0)) throw new Error("response must be greater than 0 (seconds)");
  if (!(bounce >= 0 && bounce < 1)) throw new Error("bounce must be between 0 and 1 (1 excluded)");
  const omega = (2 * Math.PI) / response;
  const dampingRatio = 1 - bounce;
  const position = (t) => {
    if (dampingRatio >= 1) return 1 - Math.exp(-omega * t) * (1 + omega * t);
    const wd = omega * Math.sqrt(1 - dampingRatio * dampingRatio);
    return 1 - Math.exp(-dampingRatio * omega * t) * (Math.cos(wd * t) + ((dampingRatio * omega) / wd) * Math.sin(wd * t));
  };
  // search backward for the last moment it strayed beyond the threshold from the end
  const step = 0.001;
  let duration = 0;
  for (let t = 4; t >= 0; t -= step) {
    if (Math.abs(1 - position(t)) > SETTLE) { duration = t + step; break; }
  }
  const samples = Math.min(40, Math.max(12, Math.round((duration * 1000) / 16)));
  const points = [];
  let overshoot = 0;
  for (let i = 0; i <= samples; i++) {
    const value = i === samples ? 1 : position((duration * i) / samples);
    overshoot = Math.max(overshoot, value - 1);
    points.push(Number(value.toFixed(4)));
  }
  const stiffness = (2 * Math.PI / response) ** 2;
  const damping = 2 * dampingRatio * Math.sqrt(stiffness);
  return {
    response: Number(response.toFixed(4)),
    bounce: Number(bounce.toFixed(4)),
    dampingRatio: Number(dampingRatio.toFixed(4)),
    stiffness: Number(stiffness.toFixed(1)),
    damping: Number(damping.toFixed(2)),
    mass: 1,
    durationMs: Math.round(duration * 1000),
    overshootPct: Number((overshoot * 100).toFixed(1)),
    points,
    linear: `linear(${points.join(", ")})`,
  };
}

function gsapPath(points) {
  const n = points.length - 1;
  return points.map((y, i) => `${i === 0 ? "M" : "L"}${Number((i / n).toFixed(4))},${y}`).join(" ");
}

export function formatSpring(s, format = "css", name = "custom") {
  if (!FORMATS.includes(format)) {
    throw new Error(`unknown format "${format}", choose from: ${FORMATS.join(", ")}`);
  }
  const durSec = Number((s.durationMs / 1000).toFixed(3));
  const cap = name.charAt(0).toUpperCase() + name.slice(1);
  let code = "";
  let extra = {};

  switch (format) {
    case "css":
      code = `duration ${s.durationMs}ms · overshoot ${s.overshootPct}% · stiffness ${s.stiffness} / damping ${s.damping}\ntransition-timing-function: ${s.linear};\ntransition-duration: ${s.durationMs}ms;`;
      extra = { timingFunction: s.linear, duration: `${s.durationMs}ms` };
      break;
    case "tailwind":
      code = [
        "/* Tailwind v4 (@theme) */",
        "@theme {",
        `  --ease-spring-${name}: ${s.linear};`,
        "}",
        `/* usage: class="transition-[transform,opacity] ease-spring-${name} duration-[${s.durationMs}ms]" */`,
        "",
        "// Tailwind v3 (tailwind.config.js)",
        "transitionTimingFunction: {",
        `  "spring-${name}": "${s.linear}",`,
        "}",
      ].join("\n");
      extra = {
        themeVar: `--ease-spring-${name}`,
        utility: `ease-spring-${name} duration-[${s.durationMs}ms]`,
        v3Key: `spring-${name}`,
        transitionTimingFunction: { [`spring-${name}`]: s.linear },
      };
      break;
    case "motion":
      // stiffness and damping given directly: Motion's visualDuration multiplies by 1.2, so the same-named feel would be slower than CSS, Reanimated, Compose
      code = `{ type: "spring", stiffness: ${s.stiffness}, damping: ${s.damping}, mass: 1 }`;
      extra = { type: "spring", stiffness: s.stiffness, damping: s.damping, mass: 1 };
      break;
    case "react-spring":
      code = `{ tension: ${s.stiffness}, friction: ${s.damping}, mass: 1 }`;
      extra = { tension: s.stiffness, friction: s.damping, mass: 1 };
      break;
    case "reanimated":
      code = `withSpring(v, { stiffness: ${s.stiffness}, damping: ${s.damping}, mass: 1 })`;
      extra = { fn: "withSpring", config: { stiffness: s.stiffness, damping: s.damping, mass: 1 } };
      break;
    case "gsap": {
      const path = gsapPath(s.points);
      code = [
        "// GSAP has no native physical spring; needs the gsap/CustomEase plugin, or fall back to a sample-point array / CSS linear()",
        `const spring${cap}Points = [${s.points.join(", ")}];`,
        `// 1. CustomEase (needs import { CustomEase } from "gsap/CustomEase"; gsap.registerPlugin(CustomEase);)`,
        `CustomEase.create("spring-${name}", "${path}");`,
        `gsap.to(target, { x: 100, duration: ${durSec}, ease: "spring-${name}" });`,
        `// 2. Fallback without a plugin: CSS transition transition: transform ${s.durationMs}ms ${s.linear};`,
      ].join("\n");
      extra = {
        plugin: "CustomEase",
        easeName: `spring-${name}`,
        duration: durSec,
        points: s.points,
        svgPath: path,
        cssFallback: `transition: transform ${s.durationMs}ms ${s.linear};`,
      };
      break;
    }
    case "swiftui":
      code = `.spring(duration: ${s.response}, bounce: ${s.bounce})`;
      extra = { duration: s.response, bounce: s.bounce };
      break;
    case "uikit":
      code = [
        `let timing = UISpringTimingParameters(dampingRatio: ${s.dampingRatio}, initialVelocity: .zero)`,
        `let animator = UIViewPropertyAnimator(duration: ${s.response}, timingParameters: timing)`,
      ].join("\n");
      extra = { duration: s.response, dampingRatio: s.dampingRatio, initialVelocity: 0 };
      break;
    case "compose":
      code = `spring(dampingRatio = ${s.dampingRatio}f, stiffness = ${s.stiffness}f)`;
      extra = { dampingRatio: s.dampingRatio, stiffness: s.stiffness };
      break;
    case "flutter":
      code = [
        `const spring = SpringDescription(mass: 1, stiffness: ${s.stiffness}, damping: ${s.damping});`,
        `final simulation = SpringSimulation(spring, 0.0, 1.0, 0.0);`,
      ].join("\n");
      extra = { mass: 1, stiffness: s.stiffness, damping: s.damping, simulation: "SpringSimulation(spring, 0.0, 1.0, 0.0)" };
      break;
  }

  return {
    ...s,
    ...extra,
    format,
    code,
  };
}

function formatTokens(format = "css") {
  if (!FORMATS.includes(format)) {
    throw new Error(`unknown format "${format}", choose from: ${FORMATS.join(", ")}`);
  }
  const entries = Object.entries(PRESETS).map(([name, preset]) => [name, { ...formatSpring(spring(preset), format, name), use: preset.use }]);

  if (format === "css") {
    const lines = [":root {"];
    for (const [name, s] of entries) {
      lines.push(`  /* ${name}: ${s.use}; overshoot ${s.overshootPct}% */`);
      lines.push(`  --spring-${name}: ${s.linear};`);
      lines.push(`  --spring-${name}-duration: ${s.durationMs}ms;`);
    }
    for (const [name, value] of Object.entries(EASINGS)) lines.push(`  --ease-${name}: ${value};`);
    lines.push("}");
    return lines.join("\n");
  }

  if (format === "tailwind") {
    const v4 = ["/* Tailwind v4 (@theme) */", "@theme {"];
    const usage = ["/* usage:"];
    const v3 = ["// Tailwind v3 (tailwind.config.js → theme.extend)", "transitionTimingFunction: {"];
    for (const [name, s] of entries) {
      v4.push(`  /* ${name}: ${s.use} (${s.durationMs}ms) */`);
      v4.push(`  --ease-spring-${name}: ${s.linear};`);
      usage.push(` * ${name}: class="transition-[transform,opacity] ease-spring-${name} duration-[${s.durationMs}ms]"`);
      v3.push(`  "spring-${name}": "${s.linear}",`);
    }
    for (const [name, value] of Object.entries(EASINGS)) {
      v4.push(`  --ease-${name}: ${value};`);
      v3.push(`  "${name}": "${value}",`);
    }
    v4.push("}");
    usage.push(" */");
    v3.push("}");
    return [...v4, "", ...usage, "", ...v3].join("\n");
  }

  if (format === "motion") {
    const lines = ["// stiffness and damping are the same spring as the same-named feel in CSS, Reanimated, Compose; visualDuration is not used, its conversion is not the same thing as response here", "export const springs = {"];
    for (const [name, s] of entries) {
      lines.push(`  /** ${s.use} */`);
      lines.push(`  ${name}: { type: "spring", stiffness: ${s.stiffness}, damping: ${s.damping}, mass: 1 },`);
    }
    lines.push("};", "", "/** Where springs are not used: press and short deceleration, symmetric back-and-forth, accelerating exit */", "export const easings = {", "  out: [0.23, 1, 0.32, 1],", "  inOut: [0.77, 0, 0.175, 1],", "  exit: [0.55, 0, 1, 0.45],", "};");
    return lines.join("\n");
  }

  if (format === "react-spring") {
    const lines = ["export const springs = {"];
    for (const [name, s] of entries) {
      lines.push(`  /** ${s.use} */`);
      lines.push(`  ${name}: { tension: ${s.stiffness}, friction: ${s.damping}, mass: 1 },`);
    }
    lines.push("};");
    return lines.join("\n");
  }

  if (format === "reanimated") {
    const lines = ["import { withSpring } from \"react-native-reanimated\";", "", "export const springs = {"];
    for (const [name, s] of entries) {
      lines.push(`  /** ${s.use} */`);
      lines.push(`  ${name}: { stiffness: ${s.stiffness}, damping: ${s.damping}, mass: 1 },`);
    }
    lines.push("};", "// usage: sv.value = withSpring(v, springs.snap);");
    return lines.join("\n");
  }

  if (format === "gsap") {
    const lines = [
      "// GSAP has no native spring: needs the gsap/CustomEase plugin; without a plugin fall back to a CSS linear() transition",
      "// import gsap from \"gsap\"; import { CustomEase } from \"gsap/CustomEase\"; gsap.registerPlugin(CustomEase);",
      "export const springPoints = {",
    ];
    for (const [name, s] of entries) {
      lines.push(`  ${name}: [${s.points.join(", ")}],`);
    }
    lines.push("};", "");
    for (const [name, s] of entries) {
      lines.push(`// ${name} (${s.use}): duration ${Number((s.durationMs / 1000).toFixed(3))}s`);
      lines.push(`CustomEase.create("spring-${name}", "${gsapPath(s.points)}");`);
      lines.push(`// CSS fallback: transition: transform ${s.durationMs}ms ${s.linear};`);
    }
    return lines.join("\n");
  }

  if (format === "swiftui") {
    const lines = ["import SwiftUI", "", "extension Animation {"];
    for (const [name, s] of entries) {
      const cap = name.charAt(0).toUpperCase() + name.slice(1);
      lines.push(`  /// ${s.use}`);
      lines.push(`  static let spring${cap} = Animation.spring(duration: ${s.response}, bounce: ${s.bounce})`);
    }
    lines.push("}");
    return lines.join("\n");
  }

  if (format === "uikit") {
    const lines = ["import UIKit", "", "enum Springs {"];
    for (const [name, s] of entries) {
      lines.push(`  /// ${s.use}`);
      lines.push(`  static func ${name}() -> UIViewPropertyAnimator {`);
      lines.push(`    let timing = UISpringTimingParameters(dampingRatio: ${s.dampingRatio}, initialVelocity: .zero)`);
      lines.push(`    return UIViewPropertyAnimator(duration: ${s.response}, timingParameters: timing)`);
      lines.push("  }");
    }
    lines.push("}");
    return lines.join("\n");
  }

  if (format === "compose") {
    const lines = [
      "import androidx.compose.animation.core.SpringSpec",
      "import androidx.compose.animation.core.spring",
      "",
      "object Springs {",
    ];
    for (const [name, s] of entries) {
      lines.push(`  /** ${s.use} */`);
      lines.push(`  fun <T> ${name}(): SpringSpec<T> = spring(dampingRatio = ${s.dampingRatio}f, stiffness = ${s.stiffness}f)`);
    }
    lines.push("}");
    return lines.join("\n");
  }

  if (format === "flutter") {
    const lines = [
      "import 'package:flutter/physics.dart';",
      "",
      "class Springs {",
    ];
    for (const [name, s] of entries) {
      lines.push(`  /// ${s.use}`);
      lines.push(`  static const ${name} = SpringDescription(mass: 1, stiffness: ${s.stiffness}, damping: ${s.damping});`);
    }
    lines.push(
      "",
      "  static SpringSimulation simulation(SpringDescription spring, {double start = 0.0, double end = 1.0, double velocity = 0.0}) =>",
      "      SpringSimulation(spring, start, end, velocity);",
      "}",
    );
    return lines.join("\n");
  }
}

function parseArgs(argv) {
  const args = { json: argv.includes("--json"), format: "css" };
  for (let i = 0; i < argv.length; i++) {
    const key = argv[i];
    if (["--response", "--bounce", "--stiffness", "--damping", "--mass"].includes(key)) {
      const value = Number(argv[++i]);
      if (!Number.isFinite(value)) throw new Error(`${key} needs a number`);
      args[key.slice(2)] = value;
    } else if (key === "--format") {
      const fmt = argv[++i];
      if (!fmt || fmt.startsWith("--")) throw new Error(`--format needs a format: ${FORMATS.join(", ")}`);
      args.format = fmt;
    } else if (key === "--tokens") args.tokens = true;
    else if (key === "--json") continue;
    else if (!key.startsWith("--")) args.preset = key;
    else throw new Error(`unknown argument: ${key}`);
  }
  return args;
}

function main() {
  const argv = process.argv.slice(2);
  if (!argv.length || argv.includes("-h") || argv.includes("--help")) {
    console.log(`usage: node spring.mjs <${Object.keys(PRESETS).join("|")}> | --response seconds [--bounce 0–0.9] | --stiffness N --damping N [--mass N] | --tokens [--format <${FORMATS.join("|")}>] [--json]`);
    process.exit(argv.length ? 0 : 2);
  }
  const args = parseArgs(argv);
  if (!FORMATS.includes(args.format)) {
    throw new Error(`unknown format "${args.format}", choose from: ${FORMATS.join(", ")}`);
  }
  if (args.tokens) {
    if (args.json) {
      console.log(JSON.stringify(Object.fromEntries(Object.entries(PRESETS).map(([k, p]) => [k, { ...formatSpring(spring(p), args.format, k), use: p.use }])), null, 2));
    } else {
      console.log(formatTokens(args.format));
    }
    return;
  }
  let input;
  let name = "custom";
  if (args.preset) {
    input = PRESETS[args.preset];
    if (!input) throw new Error(`no preset ${args.preset}, choose from: ${Object.keys(PRESETS).join(", ")}`);
    name = args.preset;
  } else if (args.stiffness !== undefined && args.damping !== undefined) input = fromPhysics(args);
  else if (args.response !== undefined) input = { response: args.response, bounce: args.bounce ?? 0 };
  else throw new Error("needs a preset name, --response, or both --stiffness and --damping");
  const result = formatSpring(spring(input), args.format, name);
  if (args.json) console.log(JSON.stringify(result, null, 2));
  else console.log(result.code);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try { main(); } catch (error) { console.error(error.message); process.exit(1); }
}
