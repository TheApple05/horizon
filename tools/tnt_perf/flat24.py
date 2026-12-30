"""Make a controlled isolated arena from a copied seed-42 test world.
Never change a player world. Do not use this arena for normal terrain or
throughput claims. Run from a Horizon worktree containing tools/world_players.
"""
from pathlib import Path
import sys, gzip, struct, shutil, hashlib
sys.path.insert(0,str(Path.cwd()/'tools'))
import world_players as nbt
import anvil_dump as dump

def string(s):
    b=s.encode('ascii')
    return struct.pack('>H',len(b))+b

def main(src,dest):
    src=Path(src).resolve(strict=True)
    dest=Path(dest).resolve()
    expected=src/'data/minecraft/world_gen_settings.dat'
    original=dump.read_dat(expected)
    if original.get("DataVersion")!=5141 or original["data"]["seed"] != ("l",42):
        raise ValueError("expected a 26.4.1 seed 42 test fixture")
    dest.mkdir(parents=True, exist_ok=False)
    for f in [src/'level.dat', *src.glob('data/minecraft/*.dat'), *src.glob('players/data/*.dat')]:
        if f==expected: continue
        out=dest/f.relative_to(src)
        out.parent.mkdir(parents=True,exist_ok=True)
        shutil.copyfile(f,out)
        assert out.read_bytes()==f.read_bytes()
    rootname,root=nbt.read_nbt(expected.read_bytes())
    _,data=nbt.field(root,'data')
    _,dims=nbt.field(data,'dimensions')
    _,over=nbt.field(dims,'minecraft:overworld')
    _,gen=nbt.field(over,'generator')
    layers=[('compound',[(8,b'block',string('minecraft:'+name)),(3,b'height',struct.pack('>i',n))])
            for name,n in [('bedrock',1),('stone',3)]]
    settings=('compound',[(8,b'biome',string('minecraft:the_void')),
                          (9,b'layers',('list',10,layers)),(9,b'structure_overrides',('list',8,[]))])
    gen[1][:]=[(8,b'type',string('minecraft:flat')),(10,b'settings',settings)]
    out=dest/expected.relative_to(src)
    out.write_bytes(gzip.compress(gzip.decompress(nbt.write_nbt(rootname,root)),mtime=0))
    assert not (dest/'dimensions').exists()
    flat=dump.read_dat(out)
    f=flat['data']['dimensions']['minecraft:overworld'].pop('generator')
    assert f['type']=='minecraft:flat' and f['settings']['biome']=='minecraft:the_void'
    original['data']['dimensions']['minecraft:overworld'].pop('generator')
    assert flat==original
    print(f,hashlib.sha256(out.read_bytes()).hexdigest())
if __name__=='__main__':
    main(*sys.argv[1:])
