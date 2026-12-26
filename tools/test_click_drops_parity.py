#!/usr/bin/env python3
"""How an item leaves a hanging entity or a mob on a dedicated server, against vanilla's, seen by a vanilla client.

Alice, in survival, hits frames, paintings and cushions and shears equipment off mobs, and a zombie villager is cured.
`HangingEntity.spawnAtLocation` and `Entity.spawnAtLocation` drop an item with `ItemEntity`'s own motion: 0.2 up and up
to 0.1 to the side.

The motion to the side is random, so only its kind is compared (still, pop, other), with the place the item started
from; `check` pins that every case drops its items that way in vanilla. Horizon announces an item after its first tick,
so that tick's move is taken off again. The block over a ceiling frame always stops that move, and the wall behind a
frame or painting sometimes does, so there the distance to the block is compared within a few hundredths.
"""
import re
import sys

try:
    from . import test_locator_bar_parity as locator
except ImportError:
    import test_locator_bar_parity as locator

NAME = 'click-drops-parity'
ALICE = '[I;278005000,-707248403,-1814916367,-1817188393]'
HOME = 'tp @s 0.5 -60 0.5 0 0'
DIAMOND = 'Item:{id:"minecraft:diamond",count:1}'

CASES = []  # (name, setup commands, client actions)


def hang(name, entity, pos, data, walls, *, hits=1):
    CASES.append((name, [f'setblock {w} minecraft:stone' for w in walls]
                  + [f'summon minecraft:{entity} {pos} {{{data}}}'],
                  [f'hit-entity Alice minecraft:{entity}'] * hits))


WALL = ['0 -59 3', '1 -59 3', '0 -58 3', '1 -58 3']
hang('frame-item', 'item_frame', '0.5 -58.5 2.5', f'Facing:2b,{DIAMOND}', WALL)
hang('frame-empty', 'item_frame', '0.5 -58.5 2.5', 'Facing:2b', WALL)
hang('frame-both', 'item_frame', '0.5 -58.5 2.5', f'Facing:2b,{DIAMOND}', WALL, hits=2)
hang('frame-ceiling-item', 'item_frame', '0.5 -57.5 2.5', f'Facing:0b,{DIAMOND}', ['0 -57 2'])
hang('frame-ceiling-empty', 'item_frame', '0.5 -57.5 2.5', 'Facing:0b', ['0 -57 2'])
hang('frame-floor-item', 'item_frame', '0.5 -59.5 2.5', f'Facing:1b,{DIAMOND}', ['0 -61 2'])
hang('glow-frame-item', 'glow_item_frame', '0.5 -58.5 2.5', f'Facing:2b,{DIAMOND}', WALL)
# The first hit drops nothing, the second the frame.
hang('frame-no-drop-chance', 'item_frame', '0.5 -58.5 2.5', f'Facing:2b,ItemDropChance:0f,{DIAMOND}', WALL, hits=2)
hang('painting-small', 'painting', '0.5 -58.5 2.5',
     'facing:2b,variant:"minecraft:kebab",block_pos:[I;0,-59,2]', WALL)
hang('painting-big', 'painting', '0.5 -58.5 2.5',
     'facing:2b,variant:"minecraft:match",block_pos:[I;0,-59,2]', WALL)
hang('cushion', 'cushion', '0.5 -60 2.5', '', [])
for kind, entity, data in [('frame', 'item_frame', f'Facing:2b,{DIAMOND}'), ('cushion', 'cushion', ''),
                           ('painting', 'painting', 'facing:2b,variant:"minecraft:kebab",block_pos:[I;0,-59,2]')]:
    CASES.append((f'{kind}-blast', [*[f'setblock {w} minecraft:stone' for w in WALL],
                                    f'summon minecraft:{entity} 0.5 {-60 if kind == "cushion" else -58.5} 2.5 {{{data}}}'],
                  [f'send-cmd Alice damage @e[type=minecraft:{entity},limit=1] 1 minecraft:explosion']))


def shear(name, mob, data=''):
    CASES.append((name, ['item replace entity @s hotbar.0 with minecraft:shears',
                         f'summon minecraft:{mob} 0.5 -60 2.5 {{NoAI:1b,Silent:1b{data}}}'],
                  [f'click-entity Alice minecraft:{mob}']))


SADDLE = ',equipment:{saddle:{id:"minecraft:saddle",count:1}}'
shear('shear-pig-saddle', 'pig', SADDLE)
shear('shear-horse-saddle', 'horse', SADDLE + ',Tame:1b')
shear('shear-horse-armour', 'horse', ',Tame:1b,equipment:{body:{id:"minecraft:iron_horse_armor",count:1}}')
shear('shear-llama-carpet', 'llama', ',Tame:1b,equipment:{body:{id:"minecraft:red_carpet",count:1}}')
shear('shear-ghast-harness', 'happy_ghast', ',equipment:{body:{id:"minecraft:red_harness",count:1}}')
shear('shear-snow-golem', 'snow_golem')
shear('shear-copper-golem', 'copper_golem', ',equipment:{saddle:{id:"minecraft:poppy",count:1}}')

ARMOUR = ',equipment:{body:{id:"minecraft:wolf_armor",count:1,components:{"minecraft:damage":30}}}'
OWNED = f',Owner:{ALICE}' + ARMOUR
shear('shear-wolf', 'wolf', OWNED)
# The start point does not turn with the wolf.
shear('shear-wolf-turned', 'wolf', OWNED + ',Rotation:[90f,0f]')
shear('shear-wolf-sitting', 'wolf', OWNED + ',Sitting:1b')
shear('shear-wolf-baby', 'wolf', OWNED + ',Age:-24000')
CASES.append(('villager-cured', [], [
    'send-cmd Alice summon minecraft:zombie_villager 0.5 -60 2.5 {NoAI:1b,Silent:1b,ConversionTime:1,'
    'equipment:{mainhand:{id:"minecraft:stick",count:1}},drop_chances:{mainhand:2.0f}}']))
TWO_ITEMS = {'frame-both', 'frame-blast'}
WALL_CASES = {name for name, setup, _ in CASES if f'setblock {WALL[0]} minecraft:stone' in setup}


def script():
    steps = [('prepare', ['motions on', 'send-cmd Alice gamerule spawn_mobs false', f'send-cmd Alice {HOME}'])]
    clean = ['gamemode survival @s', 'kill @e[type=!minecraft:player,type=!minecraft:item]', 'kill @e[type=minecraft:item]',
             'item replace entity @s hotbar.0 with minecraft:air', 'setblock 0 -61 0 minecraft:grass_block',
             'fill -2 -60 1 3 -56 4 minecraft:air', HOME]
    for name, setup, actions in CASES:
        steps.append((f'{name}:setup', [f'send-cmd Alice {c}' for c in clean + setup]))
        steps.append((f'{name}:act', actions))
    return steps


ITEM = re.compile(r'Alice step=(\S+):act item (\S+) (\S+) (\S+) moving (\S+) (\S+) (\S+)')


def shown(lines):
    out = []
    for match in filter(None, map(ITEM.match, lines)):
        case = match.group(1)
        x, y, z, vx, vy, vz = (float(v) for v in match.groups()[1:])
        ticked = vy < 0.19  # ItemEntity.tick: 0.04 gravity, the move, then 0.98 drag
        # The client never sees the speed of a hop the block above stopped; the other frame cases compare it.
        blocked = ticked and vy == 0 and 'ceiling' in case
        up = 0.2 if blocked else vy / 0.98 + 0.04 if ticked else vy
        side = max(abs(vx), abs(vz))
        # Only a hop into the wall may show no motion to the side: the wall took one part, the other can round to 0.
        at_wall = ticked and vz == 0 and case in WALL_CASES and abs(z - 2.875) < 0.001
        hops = abs(up - 0.2) < 0.001 and side < 0.101 and (side > 0 or at_wall)
        kind = 'pop' if hops else 'still' if side < 0.0005 else 'other'
        if ticked:
            x, y, z = x - vx / 0.98, y - vy / 0.98, z - vz / 0.98
        # `+ 0.0` turns -0.0 into 0.0
        height = 'under the block' if 'ceiling' in case and -57.32 < y < -57.22 else f'{round(y, 2) + 0.0:.2f}'
        depth = 'at the wall' if case in WALL_CASES and 2.80 < z < 2.89 else f'{round(z, 2) + 0.0:.2f}'
        out.append(f'{case} from {round(x, 2) + 0.0:.2f} {height} {depth} drop {kind}')
    return out


def check(vanilla, vanilla_all):
    for case, _, _ in CASES:
        drops = [line for line in vanilla if line.startswith(f'{case} from')]
        if len(drops) != 1 + (case in TWO_ITEMS) or not all(line.endswith(' pop') for line in drops):
            return f'{case} does not drop as it should: {drops}'
    return None


def main():
    # Synchronous chunk writes take minutes on a hard disk, long enough for vanilla's watchdog.
    locator.PROPERTIES['sync-chunk-writes'] = 'false'
    lines = locator.one_player(NAME, script(), shown, check, __doc__.splitlines()[0], step_seconds=0.6)
    print(f'click drops: {len(lines)} lines identical')


if __name__ == '__main__':
    sys.exit(main())
