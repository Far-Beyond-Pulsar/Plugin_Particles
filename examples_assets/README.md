# Particle effect examples

Effects to play or copy: set a Particle Emitter component's **Effect** to one of these files, or copy one into the
project and open it in the effect editor. This folder is read-only.

| File | Shows |
|---|---|
| `Fire.particles` | Flames that glow, smoke lit by the scene, embers drifting on turbulence. Runs forever |
| `Smoke.particles` | One lit, soft column that grows and thins out. Runs forever |
| `Sparks.particles` | Bursts of streaks that fall, hit the scene's colliders and bounce. A burst every second |
| `Explosion.particles` | A flash, a fireball, smoke, a dust ring and bouncing debris, timed against each other. Plays once |

An effect that plays once starts when its component does. A script plays it again with `restart`.

Lengths are metres, times seconds, angles degrees and colours linear. A field a file leaves out has its default.
