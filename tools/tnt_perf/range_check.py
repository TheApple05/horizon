"""Repeat the floor case and inspect every remaining fuse on disk and on return."""
from pathlib import Path
import sys,time,math,json,collections,hashlib,re
from functools import lru_cache
sys.path.insert(0,str(Path.cwd()/'tools'))
import anvil_dump as nbt
import tnt_load as load

def saved(world):
    rows=[]
    for f in world.rglob("entities/r.*.*.mca"):
        if "dimensions" in f.parts and "overworld" not in f.parts:continue
        rx,rz=map(int,f.stem.split('.')[1:])
        for (cx,cz),p in nbt.region_payloads(f):
            t=nbt.plain(nbt.read_named(p),full=True)
            for e in t.get("Entities",[]):
                if e["id"]!="minecraft:tnt":continue
                rows.append(dict(p=e["Pos"],uuid=e['UUID'],fuse=e.get('fuse',e.get('Fuse')),motion=e.get('Motion'),chunk=[cx+32*rx,cz+32*rz]))
    return rows

def section_state(ctl, boxes, *, client=False):
    """Same joint digest as tnt_load, plus an index for exact comparisons."""
    sha=hashlib.sha256()
    counts=collections.Counter()
    parts=[]
    for data in load.read_areas(ctl,"blocks " if client else "simulation blocks ",boxes):
        raw=json.dumps(data["blocks"], separators=(",", ":")).encode()
        sha.update(raw)
        parts.append(hashlib.sha256(raw).hexdigest())
        counts.update(data['counts'])
    if len(parts)!=len(boxes):raise RuntimeError("missing chunk section")
    return dict(counts=dict(counts),digest=sha.hexdigest()),parts

def in_view(box, player, radius):
    # lan/hub.rs tracked includes a two-chunk buffer on each axis.
    offsets=(max(0,abs(math.floor(player[k]/16)-box[k]//16)-2) for k in (0,2))
    return sum(d*d for d in offsets)<radius*radius

def check_outer(ctl,report,outer):
    # Compare every out-of-view section from inside its actual tracking
    # radius. Keep the world frozen and retain any existing server state.
    if not outer:return
    empty=hashlib.sha256(b"[]").hexdigest()
    ctl('command gamemode spectator')
    pending=dict(outer)
    passes=report["outer_checks"]=[]
    while pending:
        selected=next(iter(pending))
        x,z=selected[0]+8,selected[2]+8
        ctl(f"tp {x} 208 {z}")
        load.bench.wait_loaded(ctl,lambda p:abs(p[0]-x)<1 and abs(p[2]-z)<1,100,load.bench.view_chunks(12))
        player=ctl('tnt-bench view')['pose']['position']
        boxes=[box for box in pending if in_view(box,player,10)]
        if selected not in boxes:raise RuntimeError(f"missed tracking center {x} {z}")
        a,one=section_state(ctl,boxes)
        b,two=section_state(ctl,boxes,client=True)
        if a!=b or one!=two:
            raise RuntimeError(f"wrong outer terrain when tracked: {load.differences(ctl,boxes)}")
        for box,got in zip(boxes,one):
            before,seen=pending.pop(box)
            if before!=empty and before!=got:
                raise RuntimeError(f"server state changed while frozen {box}")
            if before!=seen and seen!=empty:
                raise RuntimeError(f"unexpected visible state outside tracking area {box}")
        passes.append(dict(at=player,sections=boxes,terrain=a,server=one,client=two))

def compare_changed_sections(ctl, changed):
    # Re-read only sections that differed. Do not ignore any position.
    result=[]
    for box in changed:
        local=load.differences(ctl,[box])
        if not local["count"] or len(local["first"])!=local["count"]:
            raise RuntimeError(f"late update or excess differences in {box}: {local['count']} changes, first {local['first'][:1]}")
        result.extend(local['first'])
    return result

def saved_canestates(root, entries, *, initial):
    @lru_cache(None)
    def sections(x,z):
        file=root/f'dimensions/minecraft/overworld/region/r.{x//32}.{z//32}.mca'
        ((_,payload),)=nbt.region_payloads(file,chunk=(x%32,z%32))
        data=nbt.plain(nbt.read_named(payload),True)
        assert data["xPos"]==x and data["zPos"]==z
        return {s["Y"]:s['block_states'] for s in data['sections'] if "block_states" in s}
    def read(x,h,z):
        states=sections(x//16,z//16)[h//16]
        palette=states['palette']
        slot=0
        if len(palette)>1:
            bits=max(4,(len(palette)-1).bit_length())
            i,j=divmod((h%16)*256+(z%16)*16+x%16,64//bits)
            slot=(states['data'][i]>>(bits*j))&((1<<bits)-1)
        e=palette[slot]
        if isinstance(e,str): return e,{}
        return e.get('id') or e.get('Name') or e.get(''), e.get('properties',e.get('Properties',{}))

    records=[]
    for pos,server,client in entries:
        name,props=read(*pos)
        pattern=r'minecraft:sugar_cane\[age=([0-9]|1[0-5])\]'
        # SugarCaneBlock.randomTick in both 26.4.1 and Horizon sends
        # neither of its age-only transitions to a live client (flags 260).
        # Verify the save, then verify the reloaded state on BOTH ends.
        if not all(isinstance(s,str) and re.fullmatch(pattern,s) for s in (server,client)):
            raise RuntimeError(f"unexpected section mismatch at {pos}: {server} vs {client}")
        state=name+'[age='+str(props.get('age','0'))+']' if name=='minecraft:sugar_cane' else name
        if initial and state!=server:raise RuntimeError(f'wrong saved state at {pos}: {state} vs {server}')
        records.append([pos,state])
    return records

def verify_return(ctl,report,changes):
    if not changes:return
    ctl('save-all',timeout=90)
    ctl('disconnect')
    expected=saved_canestates(ctl.world,changes,initial=False)
    ctl('open Load')
    load.bench.wait_loaded(ctl,lambda p:True,180,load.bench.view_chunks(12))
    ctl("command gamemode spectator")
    again=report["reloaded_quiet_cells"]=[]
    for pos,state in expected:
        x,y,z=pos
        ctl(f"tp {x+.5} 206 {z+.5}")
        load.bench.wait_loaded(ctl,lambda p:abs(p[0]-x)<1 and abs(p[2]-z)<1,120,load.bench.view_chunks(12))
        box=[tuple(pos)*2]
        server,=load.read_areas(ctl,'simulation blocks ',box)
        client,=load.read_areas(ctl,'blocks ',box)
        if client['blocks']!=server['blocks'] or server['blocks']!=[[*pos,state]]:
            raise RuntimeError(f"wrong state after reload at {pos}: {server} vs {client}, saved {state}")
        again.append([pos,state])


def closed_snapshot(ctl, args, report, label, live, expected):
    """A live /save-all intentionally omits unheld chunks. Prove their
    full durable census after close and return without ticking the world."""
    if len(live)==expected:
        return live
    if not report["start_frozen"] or len(live)>expected:
        raise RuntimeError(f"{label} invalid live save {len(live)} vs {expected}")
    load.write_json(args.out/f'{label}-held.json',live)
    ctl('disconnect',timeout=150)
    closed=saved(ctl.world)
    load.write_json(args.out/f'{label}-closed.json',closed)
    result=dict(label=label,held=len(live),terminal=len(closed),expected=expected)
    report.setdefault('closed_snapshots',[]).append(result)
    by_uuid={tuple(item['uuid']):item for item in closed}
    if len(by_uuid)!=len(closed) or len(closed)!=expected:
        raise RuntimeError(f"{label} unbalanced terminal snapshot {result}")
    if len({tuple(t['uuid']) for t in live})!=len(live) or any(by_uuid.get(tuple(t['uuid']))!=t for t in live):
        raise RuntimeError(f"{label} inconsistent saved identity, position, velocity or fuse")
    ctl('open Load')
    load.bench.wait_loaded(ctl,lambda p:True,180,load.bench.view_chunks(12))
    ctl('command gamemode spectator')
    ctl(f'tnt-bench start track {args.side} audit',timeout=60)
    result['reopened']=True
    return closed


def steps(ctl,n,until):
    ctl(f'command tick sprint {n}')
    out=[]
    deadline=min(time.monotonic()+180,until)
    while len(out)<n and time.monotonic()<deadline:
        sample=ctl('tnt-bench read')
        if sample['overflow']:raise RuntimeError('feed overflow')
        out.extend(sample['rows'])
        if len(out)<n:time.sleep(.05)
    if len(out)!=n:raise RuntimeError(len(out))
    return out

def case(args):
    args.out=args.out.resolve()
    args.out.mkdir(parents=True)
    report=dict(scene=args.scene,side=args.side,count=args.side**3,mode=args.mode,
                detail=args.detail,flight=args.flight,view=args.view,floor=args.floor,
                binary=args.client.name,sha256=load.digest(args.client),completed=False,
                shots=args.shots,lan=args.lan,seed=42,size=[args.width,args.height],offscreen=True)
    with load.session(args,report) as (ctl,proc,sampler):
        load.stage(args,ctl,report)
        ctl.work_started=time.perf_counter()
        began=time.time()
        rows=load.observe(args,ctl,report,proc)
        report.update(sampler.summary([(began,time.time())]))
        load.summarize(args,rows,report)
        report['delivery']=load.delivery(args,ctl,report,args.out)
        report['until_delivery_s']=time.perf_counter()-ctl.work_started
        affected=load.affected_sections(rows)
        report['hit_sections']=len(affected)
        if affected:
            load.write_json(args.out/'affected.json',affected)
            report['terrain'],original=section_state(ctl,affected)
        time.sleep(.6)
        report['after']=load.state(ctl,load.boxes(args.side,args.floor))
        report['client_after']=load.state(ctl,load.boxes(args.side,args.floor),client=True)
        changes=[]
        errors=[]
        outer={}
        eye=ctl("tnt-bench view")["pose"]["position"]
        if affected:
            report['client_terrain'],displayed=section_state(ctl,affected,client=True)
            outer={tuple(box):(a,b) for box,a,b in zip(affected,original,displayed) if not in_view(box,eye,12)}
            report["outer_sections"]=[[box,a,b] for box,(a,b) in outer.items()]
            load.write_json(args.out/'sections.json', [
                dict(box=box,server=a,client=b) for box,a,b in zip(affected,original,displayed)
            ])
            if report['client_terrain']!=report['terrain']:
                changed=[box for box,a,b in zip(affected,original,displayed) if a!=b and tuple(box) not in outer]
                report['mismatch_sections']=changed
                try:
                    if not changed and original==displayed: raise RuntimeError("different block counts with equal states")
                    changes=compare_changed_sections(ctl,changed)
                    report['terrain_recheck']=dict(count=len(changes),first=changes)
                except RuntimeError as err:
                    errors.append(str(err))
        report["terrain_errors"]=errors
        load.effects(ctl,report,"end")
        load.check_audience(report,rows)
        report['remaining']=report['after']['counts'].get('minecraft:tnt',0)
        if report['after']!=report['client_after']:
            raise RuntimeError('displayed blocks do not match the level')
        report["loot_area"]=load.loot_area(args.side)
        sample_side=args.side if report["start"].get("loot_census") else None
        report["loot"]=load.inspect_loot(ctl,report["loot_area"],sample_side)
        report["end_view"]=ctl("tnt-bench view",timeout=args.timeout)
        report["through_recovery_s"]=time.time()-began
        if report['remaining']+report['primed']!=report['count']:
            raise RuntimeError('incorrect starting / remaining block census')
        if report['final_live'] and any(t['moved'] for t in rows[-30:]):
            raise RuntimeError('missing static tail')
        ctl("save-all",timeout=90)
        time.sleep(.5)
        current=ctl('tnt-bench view')
        player=current['pose']['position']
        if changes:
            try:
                report["quiet_cells_saved"]=saved_canestates(ctl.world,changes,initial=True)
            except Exception as err:
                errors.append(str(err))
        remaining=closed_snapshot(ctl,args,report,'initial',saved(ctl.world),report['final_live'])
        for item in remaining:
            x,y,z=item['p']
            item['distance']=max(abs(math.floor(v/16)-math.floor(w/16)) for v,w in ((x,player[0]),(z,player[2])))
        load.write_json(args.out/'saved-tnt.json',remaining)
        report['initial_player']=player
        report['saved_count']=len(remaining)
        try:
            check_outer(ctl,report,outer)
        except RuntimeError as err:
            errors.append(str(err))
        if not remaining:
            if report["final_live"] or report["blasts"]!=report["primed"]:raise RuntimeError("no remaining tnt saved")
            report.update(blasts_with_returns=report["blasts"],remaining_on_disk=0,visits=[])
            if errors:raise RuntimeError(errors)
            verify_return(ctl,report,changes)
            report['completed']=True
            return
        report['initial_chunk_span']=[min(t['distance'] for t in remaining),max(t['distance'] for t in remaining)]
        report['saved_fuses']=dict(collections.Counter(str(t['fuse']) for t in remaining))
        report['unique_uuids']=len(set(tuple(t['uuid']) for t in remaining))
        if report['saved_count']!=report['unique_uuids'] or report['saved_count']!=report['final_live']:
            raise RuntimeError('different number saved')
        ctl('command gamemode spectator')
        report['visits']=[]
        blasts=report['blasts']
        # One visit per fuse is a pessimistic bound. Every pass must
        # show real progress. Never extend the configured time limit.
        until=ctl.work_started+args.timeout
        for visit in range(1,len(remaining)+1):
            if not remaining:break
            if time.monotonic()>=until:raise TimeoutError("return visit time budget")
            # Follow the largest remaining group without issuing a ticket,
            # modifying the simulation distance or altering any fuse.
            area=collections.Counter((math.floor((t['p'][0]+80)/160),math.floor((t['p'][2]+80)/160)) for t in remaining).most_common(1)[0][0]
            target=min(remaining,key=lambda t:abs(t['p'][0]-area[0]*160)+abs(t['p'][2]-area[1]*160))
            x,y,z=target['p']
            ctl(f'tp {x} 208 {z}')
            load.bench.wait_loaded(ctl,lambda p:abs(p[0]-x)<1 and abs(p[2]-z)<1,65,load.bench.view_chunks(12))
            view=ctl('tnt-bench view')
            delivery={}
            load.effects(ctl,delivery,"start")
            after=steps(ctl,max(24,min(100,int(target['fuse'])+1)),until)
            load.write_json(args.out/f'resume-{visit}-ticks.json',after)
            if any(t['moved']!=t['audit']['distinct_moved'] or t['blasts']!=t['audit']['distinct_blasts'] for t in after):
                raise RuntimeError('duplicate event on return')
            ctl("save-all",timeout=90)
            time.sleep(.5)
            load.effects(ctl,delivery,"end")
            load.check_audience(delivery,after)
            expected=report['primed']-blasts-sum(t['blasts'] for t in after)
            still=closed_snapshot(ctl,args,report,f'return-{visit}',saved(ctl.world),expected)
            load.write_json(args.out/f'saved-{visit}-tnt.json',still)
            before={tuple(t['uuid']):t['fuse'] for t in remaining}
            after_ids={tuple(t['uuid']):t['fuse'] for t in still}
            v=dict(at=view['pose']['position'],tracked=view['tracked'],before=len(remaining),
                   moved=max(t['moved'] for t in after),blasts=sum(t['blasts'] for t in after),
                   loaded_at_end=after[-1]['live'],all_saved=len(still),unique=len(after_ids),
                   sample_resolved=tuple(target['uuid']) not in after_ids)
            v['audience']=delivery['audience']
            report['visits'].append(v)
            print(v,flush=True)
            if not v['moved'] or not v['blasts']:raise RuntimeError("no activity on return")
            if len(after_ids)!=len(still) or not after_ids.keys()<=before.keys():
                raise RuntimeError("new or duplicate identity after moving")
            if any(before[k]<f or f<=0 for k,f in after_ids.items()):
                raise RuntimeError("unexpected remaining fuse")
            blasts+=v['blasts']
            if len(still)+blasts!=report['primed']:raise RuntimeError("unbalanced persistent count on return")
            remaining=still
        report['blasts_with_returns']=blasts
        report['remaining_on_disk']=len(remaining)
        if remaining or blasts!=report['primed']:raise RuntimeError("did not reach every fuse")
        report['initial_unfinished']=report.pop('unfinished',False)
        report['complete_with_returns']=True
        if errors:raise RuntimeError(errors)
        verify_return(ctl,report,changes)
        report['completed']=True

if __name__=='__main__':
    load.run=case
    load.main()
