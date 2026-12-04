# Play and strong-feel controls

Mini-games, lotteries, gacha, timed nurture, and strong-feel controls like knobs, levers, and joysticks: the process itself is the product. Users come to watch the reel slow down, the coins get pushed off, the plush nearly slip. Read this file first for this kind of interface; the other guidelines still apply as usual.

## First inventory the specific objects and states

Fill in the object and state table first, then choose references, produce concepts or draw the grayscale structure. Listing only pages, buttons and generic resources does not count as done:

| Specific object | How users recognize it | How the main action changes it | Required states | Visible feedback of each state | Media and rendering cost |
| --- | --- | --- | --- | --- | --- |

Objects cover what users really control, generate, consume and settle in this game; states list start, operable, input or performance, locked, settlement, failure and recovery along the core loop; delete states the game does not have, add specific states it does have. Every object and state must be recognizable on screen; never fill the gap with one static image and different text.

Then write one core loop `main action → specific object change → visible feedback → next operation or settlement`, marking the single hero and single main action of each screen. State the main viewport's input method and where feedback appears; write touch and pointer separately only when they really differ, never two identical descriptions. When objects or states are missing, the core loop cannot be walked, or input or feedback cannot be executed, go back to the inventory; do not start media production or grayscale structure.

## The process is the gameplay

- A performance can be longer than an ordinary interface transition, for example three reels stopping one after another over about 2 seconds in total; don't cut it short by the rule "over 500ms makes people wait".
- Once a fee is charged and a result is out, save it first: a refresh doesn't lose it, it isn't charged twice, and the reward settles only once. At which moment to save is decided by the gameplay.
- During the performance, state which actions are locked; mashing the button must not charge repeatedly.
- Gestures like knobs and levers follow the hand from the press position, and count as one only once past the trigger point; releasing before reaching it charges nothing.
- Under reduced motion, the gameplay still computes the result as usual and the picture just jumps into place; the gameplay itself must not stop.
- Check states and changes with sequence images; judge feel at normal speed by operating directly: whether deceleration is continuous, whether it jolts when it stops, where rewards fly from and to. Use screen recordings only under the conditions in [Tools](tools.md); sequence images alone never prove the feel was verified.

## Media and rendering

- Once the object and state table is done, turn the items to be made into a media list. Characters, collectibles, props, symbols and material textures are the heroes of this kind of interface; make them with image generation by default. Hand-written SVG and CSS draw only interface icons and simple shapes; using them for characters and props falls to icon-pack quality. For making sets of images see "Media sets" in [Media](media.md), and choose media sources in that file's order; when nothing can be generated, deliver a media brief per that file; never pass off hand-drawn shapes as finished work.
- When the fun comes from space and physics, render the scene in real-time 3D, for example stacking, collision, pushing, swinging, or transparent and metal materials; generated images serve as textures and sprites; for how, see "Real-time 3D" in [Media](media.md). For natural change like tree growth and weather, a generated image set is usually better.
- Look again once the media is in the scene: lighting matches the scene, there are contact shadows, and no paper edge shows on sides, backs, and when tumbling. A generated image doesn't mean it is convincing in the scene.
