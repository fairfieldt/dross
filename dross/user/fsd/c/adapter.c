/* Oscar's single-threaded lwext4 adapter. All device I/O goes through fsd. */
#include "../vendor/lwext4/src/ext4.c"
#include <ext4_super.h>
#include <ext4_inode.h>
#include <ext4_crc32.h>
#include <string.h>
#ifndef EBADF
#define EBADF 9
#endif
#ifndef EMFILE
#define EMFILE 24
#endif
#ifndef ESTALE
#define ESTALE 116
#endif
extern int fsd_blocks(int write, uint64_t block, uint32_t count, void *buffer);
/* A flush starts here and is waited for by the next device command, or by fsd_flush_wait. */
extern int fsd_flush_begin(void),fsd_flush_wait(void);
static int io_error;
static int device_readonly;
extern void fsd_integrity(const char *file,unsigned line);
void ext4_metadata_csum_error(const char *file,unsigned line) { if(!io_error)fsd_integrity(file,line);io_error=EIO; }
int oscar_error(void) { return io_error; }
void ext4_port_trans_error(int error) { if(!io_error)io_error=error; }
static int recover_orphans(void);
/* Set while a mount that lost its disk is taken down: what it still wants to write mustn't reach the disk. */
static int discarding;
static int q_land(void);
static int q_flight;
/* A flush that whatever reaches the device next waits for. */
static int flush_begin(void){if(discarding)return 0;int e=fsd_flush_begin();if(e)io_error=e;return e?e:io_error;}
static int flush_device(void) {if(discarding)return 0;if(q_flight)q_land();int e=fsd_flush_begin();if(!e)e=fsd_flush_wait();if(e)io_error=e;return e?e:io_error;}
/* fsd found that a flush it started failed. */
void oscar_flush_failed(int e){if(!io_error)io_error=e;}
static int dev_open(struct ext4_blockdev *b) { (void)b; return 0; }
/* A read-only mount of a filesystem whose journal needs recovery replays it here, as Linux does for a read-only
 * mount: the mount sees the recovered filesystem and the disk is not written. Replayed device blocks, sorted;
 * bounded, and past the bound the mount is refused as it was before. A 32-bit machine may have 112 MB in all (the Sony
 * VAIO C1MSX), and the bound is held twice over while the table grows. */
#if UINTPTR_MAX == 0xffffffffu
#define OV_MAX_BYTES (16u<<20)
#else
#define OV_MAX_BYTES (64u<<20)
#endif
static uint64_t *ov_lba;static unsigned char *ov_data;static uint32_t ov_count,ov_cap,ov_block;static int ov_on;
static uint32_t ov_at(uint64_t lba){uint32_t lo=0,hi=ov_count;while(lo<hi){uint32_t mid=lo+(hi-lo)/2;if(ov_lba[mid]<lba)lo=mid+1;else hi=mid;}return lo;}
static int ov_put(uint64_t lba,const unsigned char *src){
    uint32_t i=ov_at(lba);
    if(i<ov_count && ov_lba[i]==lba){memcpy(ov_data+(size_t)i*ov_block,src,ov_block);return 0;}
    if(ov_count==ov_cap){
        uint32_t cap=ov_cap?ov_cap*2:256,most=OV_MAX_BYTES/ov_block;if(cap>most)cap=most;if(cap<=ov_count)return EROFS;
        uint64_t *l=ext4_realloc(ov_lba,cap*sizeof *l);if(!l)return ENOMEM;ov_lba=l;
        unsigned char *d=ext4_realloc(ov_data,(size_t)cap*ov_block);if(!d)return ENOMEM;ov_data=d;ov_cap=cap;
    }
    memmove(ov_lba+i+1,ov_lba+i,(ov_count-i)*sizeof *ov_lba);
    memmove(ov_data+(size_t)(i+1)*ov_block,ov_data+(size_t)i*ov_block,(size_t)(ov_count-i)*ov_block);
    ov_lba[i]=lba;memcpy(ov_data+(size_t)i*ov_block,src,ov_block);ov_count++;return 0;
}
static void ov_read(void *buf,uint64_t at,uint32_t n){
    for(uint32_t i=ov_at(at);i<ov_count && ov_lba[i]<at+n;i++)memcpy((unsigned char*)buf+(ov_lba[i]-at)*ov_block,ov_data+(size_t)i*ov_block,ov_block);
}
/* How many device blocks a read-only replay keeps in memory; zero when none happened. */
uint32_t oscar_replayed_blocks(void){return ov_on?ov_count:0;}
static int dev_close(struct ext4_blockdev *b) { (void)b; return flush_device(); }
static int q_on_read(void *buf,uint64_t at,uint32_t n);
static int q_covers(uint64_t at,uint32_t n);
/* A read the queue holds all of needs nothing from the device, which may be flushing: appending to a file reads its last block. */
static int dev_read(struct ext4_blockdev *b, void *buf, uint64_t at, uint32_t n) { (void)b;if(q_covers(at,n))return q_on_read(buf,at,n);int e=fsd_blocks(0,at,n,buf);if(e && !ext4_read_is_data)io_error=e;if(!e && ov_on)ov_read(buf,at,n);return e?e:q_on_read(buf,at,n); }
static unsigned char physical[4096];
static struct ext4_blockdev_iface iface;
static struct ext4_blockdev device={.bdif=&iface};
/* Device writes wait here, in memory, and reach the device in the order a crash needs (results/dross/rwfs-20261103).
 * A commit:
 *   1. file data and journal blocks, flush: a commit block never describes what isn't stable;
 *   2. commit blocks, flush: if one is lost, replay stops there, and later transactions are ignored with it.
 * Metadata for its home and the journal's tail stay here, and reads see them. A checkpoint, when the journal is half
 * used, on a timer and at unmount, commits and then:
 *   3. metadata in its home, flush: the last version of each block, after the commits that protect it;
 *   4. the journal's tail, flush: only now can replay skip those transactions.
 * So replay may see every transaction since the last checkpoint. The tail on the disk stays valid and nonzero from the
 * start of the journal session. Two kinds of file data can't simply be written:
 *   - into a block freed since the last commit: a crash before that commit would show it in the file that held the block;
 *   - into a block journaled since the last checkpoint: replay could write the old metadata over it. */
extern size_t fsd_queue_memory(size_t bytes);
/* The queue is pinned for the mount's life: QUEUE_FULL, or less on a machine with less than 1 GiB (fsd_queue_bytes, a
 * 32nd of the memory: 2 MiB on the 112 MB VAIO). A smaller queue has a smaller free quarter that oscar_maintain keeps
 * for a commit's journal blocks: its transactions also end before they need more than half that (q_transaction_most),
 * leaving the rest for the request that passes the bound. A new group's inode table goes around it
 * (ext4_port_zero_blocks). */
extern size_t fsd_queue_bytes(void);
#define QUEUE_FULL (32u<<20)
static size_t queue_bytes,q_run_bytes;
#define QUEUE_FREED 256
static unsigned char *q_data,*q_run;
static uint64_t *q_lba;
static uint32_t *q_hash,*q_at,*q_order;
static unsigned char *q_class,*q_inflight;
static uint32_t q_side_count;
static uint32_t q_slots,q_limit,q_mask,q_count,q_block,q_journal;
static int q_on,q_draining,q_uncommitted;
static struct {uint64_t start,count;} q_freed[QUEUE_FREED];
static uint32_t q_freed_count,q_freed_lost,q_units;
/* The most written in one command: a run of neighbouring blocks, copied together. An eighth of the queue up to this. */
#define Q_RUN (1u<<20)
/* Blocks journaled since the last checkpoint. */
/* Each a u64: from the queue's size, a 1024th of it, and at least 4096 (a 16 MiB journal's blocks, as fsd formats one,
 * with room). Past three quarters full it stops counting (q_journaled_lost), which costs a checkpoint before file data
 * goes into a journaled block, until the next checkpoint. */
static uint32_t q_journaled_slots;
#define Q_JOURNALED q_journaled_slots
static uint64_t *q_journaled;
static uint32_t q_journaled_count;
static int q_journaled_lost;
static int queue_init(uint32_t block){
    /* Sized once: the memory is kept for every later mount. */
    if(!queue_bytes){
        queue_bytes=fsd_queue_bytes();if(queue_bytes>QUEUE_FULL)queue_bytes=QUEUE_FULL;q_run_bytes=queue_bytes/8<Q_RUN?queue_bytes/8:Q_RUN;
        q_journaled_slots=4096;while(q_journaled_slots<queue_bytes/1024)q_journaled_slots*=2;
    }
    q_block=block;q_slots=queue_bytes/block;q_limit=q_slots/4*3;
    uint32_t table=4;while(table<q_slots*2)table*=2;q_mask=table-1;
    size_t bytes=queue_bytes+q_run_bytes+Q_JOURNALED*(size_t)8+q_slots*(size_t)(8+4+4+1+1)+table*(size_t)4;
    static unsigned char *memory;
    if(!memory)memory=(unsigned char*)(uintptr_t)fsd_queue_memory(bytes);
    unsigned char *m=memory;if(!m)return ENOMEM;
    q_count=0;q_journal=0;q_uncommitted=0;q_draining=0;q_freed_count=0;q_freed_lost=0;q_journaled_count=0;q_journaled_lost=0;q_flight=0;q_side_count=0;
    memset(m+queue_bytes+q_run_bytes+Q_JOURNALED*(size_t)8+q_slots*(size_t)(8+4+4),0,table*(size_t)4+q_slots*(size_t)2);
    q_data=m;m+=queue_bytes;q_run=m;m+=q_run_bytes;q_journaled=(void*)m;m+=Q_JOURNALED*(size_t)8;q_lba=(void*)m;m+=q_slots*(size_t)8;q_at=(void*)m;m+=q_slots*(size_t)4;
    q_order=(void*)m;m+=q_slots*(size_t)4;q_hash=(void*)m;m+=table*(size_t)4;q_class=m;m+=q_slots;q_inflight=m;
    return 0;
}
static uint32_t q_probe(uint64_t lba){return (uint32_t)((lba*0x9e3779b97f4a7c15ull)>>32)&q_mask;}
/* The queue's slot for a device block, or -1. */
static int64_t q_find(uint64_t lba){for(uint32_t h=q_probe(lba);q_hash[h];h=(h+1)&q_mask)if(q_lba[q_hash[h]-1]==lba)return q_hash[h]-1;return -1;}
static uint32_t q_add(uint64_t lba,int class){
    uint32_t i=q_count++,h=q_probe(lba);while(q_hash[h])h=(h+1)&q_mask;
    q_hash[h]=i+1;q_at[i]=h;q_lba[i]=lba;q_class[i]=class;
    if(class==EXT4_WRITE_JOURNAL||class==EXT4_WRITE_COMMIT)q_journal++;
    return i;
}
static int q_stage(uint32_t i){int c=q_class[i];return c==EXT4_WRITE_DATA||c==EXT4_WRITE_UNJOURNALED||c==EXT4_WRITE_JOURNAL?0:c==EXT4_WRITE_COMMIT?1:c==EXT4_WRITE_HOME?2:3;}
static int q_before(uint32_t a,uint32_t b){int s=q_stage(a),t=q_stage(b);return s!=t?s<t:q_lba[a]<q_lba[b];}
static void q_sift(uint32_t *o,uint32_t at,uint32_t n){
    for(;;){uint32_t big=at,l=at*2+1,r=l+1;if(l<n&&q_before(o[big],o[l]))big=l;if(r<n&&q_before(o[big],o[r]))big=r;if(big==at)return;uint32_t t=o[at];o[at]=o[big];o[big]=t;at=big;}
}
/* Writes one stage's blocks from `from`, joining neighbours; returns where the next stage starts. */
static uint32_t q_order_end;
static uint32_t q_write_stage(uint32_t from,int stage){
    uint32_t i=from,per_run=q_run_bytes/q_block;
    while(i<q_order_end && q_stage(q_order[i])==stage && !io_error){
        uint64_t first=q_lba[q_order[i]];uint32_t n=0;
        while(i+n<q_order_end && n<per_run && q_stage(q_order[i+n])==stage && q_lba[q_order[i+n]]==first+n){memcpy(q_run+n*(size_t)q_block,q_data+q_order[i+n]*(size_t)q_block,q_block);n++;}
        int e=fsd_blocks(1,first,n,q_run);if(e)io_error=e;
        i+=n;
    }
    while(i<q_order_end && q_stage(q_order[i])==stage)i++;
    return i;
}
/* Heap sort of q_order[from..to) by stage, then block. */
static void q_sort(uint32_t from,uint32_t to){
    uint32_t n=to-from,*o=q_order+from;
    for(uint32_t i=n/2;i-->0;)q_sift(o,i,n);
    for(uint32_t i=n;i-->1;){uint32_t t=o[0];o[0]=o[i];o[i]=t;q_sift(o,0,i);}
}
/* Every device command waits for a flush begun before it, so a flush begun here orders what follows as one waited for. */
static int q_flush_if(int wrote){if(wrote && !io_error)flush_begin();return io_error;}
/* After a commit: what it wrote leaves, and what waits for a checkpoint or the next commit stays. */
static void q_drop_written(void){
    for(uint32_t i=0;i<q_count;i++)q_hash[q_at[i]]=0;
    uint32_t kept=0;
    for(uint32_t i=0;i<q_count;i++){
        if(q_inflight[i]){q_inflight[i]=0;continue;}
        if(kept!=i){memcpy(q_data+(size_t)kept*q_block,q_data+(size_t)i*q_block,q_block);q_lba[kept]=q_lba[i];q_class[kept]=q_class[i];}
        uint32_t h=q_probe(q_lba[kept]);while(q_hash[h])h=(h+1)&q_mask;
        q_hash[h]=kept+1;q_at[kept]=h;kept++;
    }
    q_count=kept;
}
/* A commit or checkpoint in flight: one of its stages is written and flushing, and the next waits for that flush while
 * fsd serves other requests. Its blocks are marked in q_inflight; writing one of them, committing, checkpointing or a
 * flush waited for lands it first (q_land), writing the rest. What is written meanwhile joins the queue for the next
 * commit, which lands this first, so the order on the disk is the same as when each flush was waited for. */
static int q_flight_stage,q_flight_last,q_flight_checkpoint,q_flight_keep_freed,q_flight_freed_lost;
static uint32_t q_flight_at,q_flight_freed,q_flight_frees,q_frees,q_flight_journal;
/* Metadata for its home, or the journal's superblock, written again while a checkpoint in flight has yet to write the
 * earlier version: the new one waits here and joins the queue when the flight lands, so it reaches the disk with the next
 * checkpoint, after what covers it, as it would have if this checkpoint had been waited for. Reads see it. */
#define Q_SIDE 64
static uint64_t q_side_lba[Q_SIDE];
static unsigned char q_side_class[Q_SIDE];
static unsigned char q_side_data[Q_SIDE][4096];
static int q_side_room(uint64_t at,uint32_t n){
    uint32_t more=0;
    for(uint32_t i=0;i<n;i++){int found=0;for(uint32_t t=0;t<q_side_count;t++)found|=q_side_lba[t]==at+i;more+=!found;}
    return q_side_count+more<=Q_SIDE;
}
static void q_side_put(uint64_t lba,int class,const unsigned char *data){
    uint32_t t=0;while(t<q_side_count && q_side_lba[t]!=lba)t++;
    if(t==q_side_count){q_side_lba[t]=lba;q_side_count++;}
    q_side_class[t]=class;
    memcpy(q_side_data[t],data,q_block);
}
/* The frees this commit carried are committed; those recorded since wait for the next. */
static void q_forget_freed(void){
    uint32_t later=q_freed_count-q_flight_freed;
    memmove(q_freed,q_freed+q_flight_freed,later*sizeof *q_freed);q_freed_count=later;
    q_freed_lost=(q_freed_lost && !q_flight_freed_lost) || (q_flight_freed_lost && q_frees!=q_flight_frees);
}
/* Writes the stages of q_order from q_flight_stage to q_flight_last, a flush after each. With `fly`, returns in flight
 * after a flush that something still waits for. */
static int q_stages(int fly){
    while(q_flight_stage<=q_flight_last){
        uint32_t next=q_write_stage(q_flight_at,q_flight_stage);int wrote=next>q_flight_at;
        q_flush_if(wrote);q_flight_at=next;q_flight_stage++;
        if(io_error)return io_error;
        if(fly && wrote && next<q_order_end){q_flight=1;return 0;}
    }
    if(q_order_end)q_drop_written();
    for(uint32_t t=0;t<q_side_count;t++){
        int64_t s=q_find(q_side_lba[t]);
        if(s<0){if(q_count==q_slots){io_error=EIO;break;}s=q_add(q_side_lba[t],q_side_class[t]);}
        else q_class[s]=q_side_class[t];
        memcpy(q_data+(size_t)s*q_block,q_side_data[t],q_block);
    }
    q_side_count=0;
    /* Journal blocks counted since the checkpoint began are the next one's. */
    if(q_flight_checkpoint)q_journal-=q_flight_journal;
    else if(!q_flight_keep_freed)q_forget_freed();
    return 0;
}
static int q_land(void){if(!q_flight)return io_error;q_flight=0;return q_stages(0);}
/* A commit; with `fly`, it may return in flight. */
static int q_commit_begin(int keep_freed,int fly){
    if(!q_on || q_draining || io_error)return io_error;
    if(q_flight){int e=q_land();if(e)return e;}
    uint32_t n=0;for(uint32_t i=0;i<q_count;i++)if(q_stage(i)<2){q_order[n++]=i;q_inflight[i]=1;}
    q_sort(0,n);
    q_order_end=n;
    q_flight_checkpoint=0;q_flight_keep_freed=keep_freed;q_flight_freed=q_freed_count;q_flight_freed_lost=q_freed_lost;q_flight_frees=q_frees;
    q_uncommitted=0;
    q_flight_at=0;q_flight_stage=0;q_flight_last=1;
    return q_stages(fly);
}
static int q_commit_keeping_freed(void){return q_commit_begin(1,0);}
static int q_commit(void){return q_commit_begin(0,0);}
/* For fsd's loop: whether something is in flight, and the next stage once its flush is done. */
int oscar_flight(void){return q_flight;}
int oscar_land(void){if(!q_flight)return io_error;q_flight=0;return q_stages(1);}
/* Metadata for a block whose data still waits: the block was freed and taken for metadata, and a transaction waiting to
 * commit may still say the data is a file's. Writing the data first keeps that true at every commit block, and this may
 * come from inside a commit, whose own frees aren't committed yet. */
static int q_metadata_over_data(uint64_t at,uint32_t n){
    for(uint32_t i=0;i<n;i++){int64_t s=q_find(at+i);if(s>=0 && q_class[s]==EXT4_WRITE_DATA)return q_commit_keeping_freed();}
    return io_error;
}
/* Whether a block the checkpoint will write home has file data waiting in the queue: freed since and taken for
 * metadata. Writing home over it would drop that data, so it must reach the disk with a commit first. */
static int q_home_over_data(struct jbd_journal *journal){
    struct jbd_trans *trans;
    TAILQ_FOREACH(trans,&journal->cp_queue,trans_node){
        struct jbd_buf *b;
        TAILQ_FOREACH(b,&trans->buf_queue,buf_node)
            for(uint32_t u=0;u<q_units;u++){int64_t s=q_find(b->block_rec->lba*q_units+u);if(s>=0 && q_class[s]==EXT4_WRITE_DATA)return 1;}
    }
    return 0;
}
static int q_checkpoint_begin(int fly){
    struct ext4_mountpoint *mp=ext4_get_mount("/");
    if(!q_on || q_draining || io_error)return io_error;
    if(q_flight){int e=q_land();if(e)return e;}
    struct jbd_journal *journal=mp?mp->fs.jbd_journal:NULL;
    /* What isn't committed yet goes out in this checkpoint's first two stages, in a commit's order, before any metadata
     * home. Only data under a block going home needs a commit, waited for, before. */
    if(journal && q_home_over_data(journal) && q_commit())return io_error;
    q_draining=1;
    /* Every transaction is in the queue: finish them. Their blocks join what is still to be written. */
    if(journal && !TAILQ_EMPTY(&journal->cp_queue)){int e=jbd_journal_checkpoint(journal);if(e && !io_error)io_error=e;}
    q_draining=0;
    if(io_error)return io_error;
    for(uint32_t i=0;i<q_count;i++){q_order[i]=i;q_inflight[i]=1;}
    q_sort(0,q_count);
    q_order_end=q_count;
    /* What is journaled from now on is the next checkpoint's to finish. Data written meanwhile waits in the queue for a
     * commit, which lands this first, so it reaches the disk after this checkpoint's tail. */
    q_flight_journal=q_journal;
    if(q_journaled_count){memset(q_journaled,0,Q_JOURNALED*(size_t)8);q_journaled_count=0;}
    q_journaled_lost=0;
    /* A dirty block outside any transaction may have joined them too: that goes first, as in a commit. */
    q_flight_checkpoint=1;q_flight_at=0;q_flight_stage=0;q_flight_last=3;
    return q_stages(fly);
}
int oscar_checkpoint(void){return q_checkpoint_begin(0);}
int oscar_end_run(void);
/* For fsd's loop: a checkpoint that returns in flight. As a sync does, it ends the run and takes the cache's blocks first. */
int oscar_checkpoint_begin(void){int e=oscar_end_run();if(!e)e=ext4_cache_flush("/");return e?e:q_checkpoint_begin(1);}
/* Half the journal used since the last checkpoint. lwext4 moves the journal's start as soon as metadata reaches this
 * queue, so it can't say what is really in use. */
static uint32_t q_journal_size(void){
    struct ext4_mountpoint *mp=ext4_get_mount("/");
    if(!mp || !mp->fs.jbd_journal)return UINT32_MAX;
    struct jbd_journal *j=mp->fs.jbd_journal;
    return jbd_get32(&j->jbd_fs->sb,maxlen)-jbd_get32(&j->jbd_fs->sb,first);
}
static int q_journal_half_used(void){return q_journal/q_units>q_journal_size()/2;}
/* The metadata blocks a run's transaction may hold before the run ends: an eighth of the journal, and with a queue
 * smaller than QUEUE_FULL no more than half of what the queue keeps free. */
static uint32_t q_transaction_most(void){
    uint32_t most=q_journal_size()/8;
    if(queue_bytes<QUEUE_FULL){uint32_t room=(q_slots-q_limit)/q_units/2;if(room<most)most=room;}
    return most;
}
static int run_open;
static int q_make_room(uint32_t n){
    /* A checkpoint in flight frees its part of the journal and queue when it lands. */
    if(q_flight && q_flight_checkpoint && (q_journal_half_used() || q_count+n>q_limit)){int e=q_land();if(e)return e;}
    if(q_journal_half_used())return oscar_checkpoint();
    if(q_count+n<=q_limit)return io_error;
    int e=q_commit();if(e)return e;
    return q_count+n>q_limit?oscar_checkpoint():io_error;
}
/* Between requests: room in the queue and the journal for whatever the next one commits. */
int oscar_maintain(void){
    struct ext4_mountpoint *mp=ext4_get_mount("/");
    if(!q_on || !mp || !mp->fs.jbd_journal)return io_error;
    if(run_open && ((mp->fs.curr_trans && mp->fs.curr_trans->data_cnt>q_transaction_most()) || q_count>q_limit || q_journal_half_used())){int e=oscar_end_run();if(e)return e;}
    if(mp->fs.curr_trans)return io_error;
    return q_make_room(1);
}
void ext4_port_block_journaled(uint64_t block){
    if(!q_on)return;
    uint32_t h=(uint32_t)((block*0x9e3779b97f4a7c15ull)>>32)&(Q_JOURNALED-1);
    for(;q_journaled[h];h=(h+1)&(Q_JOURNALED-1))if(q_journaled[h]==block+1)return;
    if(q_journaled_count==Q_JOURNALED/4*3){q_journaled_lost=1;return;}
    q_journaled[h]=block+1;q_journaled_count++;
}
static int q_was_journaled(uint64_t at,uint32_t n){
    if(q_journaled_lost)return 1;
    if(!q_journaled_count)return 0;
    for(uint64_t block=at/q_units;block<=(at+n-1)/q_units;block++)
        for(uint32_t h=(uint32_t)((block*0x9e3779b97f4a7c15ull)>>32)&(Q_JOURNALED-1);q_journaled[h];h=(h+1)&(Q_JOURNALED-1))
            if(q_journaled[h]==block+1)return 1;
    return 0;
}
static int q_freed_overlaps(uint64_t at,uint32_t n){
    if(q_freed_lost)return 1;
    for(uint32_t i=0;i<q_freed_count;i++)if(at<q_freed[i].start+q_freed[i].count && q_freed[i].start<at+n)return 1;
    return 0;
}
uint64_t ext4_port_block_settled(uint64_t block){
    if(!q_on || q_freed_lost || q_journaled_lost)return block;
    for(;;){
        uint64_t next=block;
        for(uint32_t i=0;i<q_freed_count;i++){
            uint64_t start=q_freed[i].start/q_units,end=(q_freed[i].start+q_freed[i].count)/q_units;
            if(start<=block && block<end && end>next)next=end;
        }
        if(next==block && q_was_journaled(block*q_units,q_units))next=block+1;
        if(next==block)return block;
        block=next;
    }
}
void ext4_port_blocks_freed(uint64_t lba,uint32_t count){
    if(!q_on)return;
    q_frees++;
    if(q_freed_count==QUEUE_FREED){q_freed_lost=1;return;}
    q_freed[q_freed_count].start=lba*q_units;q_freed[q_freed_count].count=(uint64_t)count*q_units;q_freed_count++;
}
static int q_write(uint64_t at,uint32_t n,const unsigned char *buf){
    int class=ext4_write_class;
    /* A block the flight has still to write keeps what it holds until the flight lands. One it has written is free:
     * what it holds from now on waits for the next commit or checkpoint. Metadata for its home and the journal's
     * superblock wait beside the versions a checkpoint in flight has yet to write (q_side_data). */
    if(q_flight)for(uint32_t i=0;i<n;i++){
        int64_t s=q_find(at+i);
        if(s<0 || !q_inflight[s])continue;
        if(q_stage(s)<q_flight_stage && class!=EXT4_WRITE_JOURNAL && class!=EXT4_WRITE_COMMIT){q_inflight[s]=0;continue;}
        if((class==EXT4_WRITE_HOME || class==EXT4_WRITE_TAIL) && q_class[s]==class && q_side_room(at,n))continue;
        int e=q_land();if(e)return e;
        break;
    }
    /* Only file data may wait here: the other writes come from inside a commit, whose buffers a checkpoint would change
     * under it. oscar_maintain keeps room for them between requests. */
    if(class==EXT4_WRITE_DATA && !q_draining){
        int e=q_freed_overlaps(at,n)?q_commit():io_error;if(e)return e;
        e=q_was_journaled(at,n)?oscar_checkpoint():q_make_room(n);if(e)return e;
    }
    /* Past the journal's tail on the disk: what replay needs would be gone. */
    if((class==EXT4_WRITE_JOURNAL||class==EXT4_WRITE_COMMIT) && q_journal/q_units+n/q_units>=q_journal_size())return io_error=EIO;
    if(class==EXT4_WRITE_HOME||class==EXT4_WRITE_UNJOURNALED){int e=q_metadata_over_data(at,n);if(e)return e;}
    if(class!=EXT4_WRITE_HOME && class!=EXT4_WRITE_TAIL)q_uncommitted=1;
    for(uint32_t i=0;i<n;i++){
        int64_t s=q_find(at+i);
        if(s>=0 && (class==EXT4_WRITE_JOURNAL||class==EXT4_WRITE_COMMIT))return io_error=EIO; /* The journal wrapped onto its own queue. */
        if(s>=0 && q_inflight[s]){q_side_put(at+i,class,buf+i*(size_t)q_block);continue;}
        if(s<0){
            if(q_count==q_slots){
                /* Everything is committed in a checkpoint, so its own writes may go straight out. Elsewhere, stop: this order can't be kept. */
                if(!q_draining)return io_error=EIO;
                int e=fsd_blocks(1,at+i,1,(void*)(buf+i*(size_t)q_block));if(e)return io_error=e;
                continue;
            }
            s=q_add(at+i,class);
        }else q_class[s]=class;
        memcpy(q_data+(size_t)s*q_block,buf+i*(size_t)q_block,q_block);
    }
    return 0;
}
static int formatting;
static int dev_write(struct ext4_blockdev *b,const void *buf,uint64_t at,uint32_t n) {
    (void)b;if(discarding)return 0;
    if(ov_on){for(uint32_t i=0;i<n;i++){int e=ov_put(at+i,(const unsigned char*)buf+i*(size_t)ov_block);if(e)return e;}return 0;}
    if(device_readonly)return EROFS;if(io_error)return io_error;
    if(q_on)return q_write(at,n,buf);
    int e=fsd_blocks(1,at,n,(void*)buf);if(e)io_error=e;return e?e:formatting?0:flush_device();
}
/* The cache of metadata blocks: fsd_cache_bytes of them, from the machine's memory, at least 64 blocks. */
extern size_t fsd_cache_bytes(void);
uint32_t ext4_port_cache_blocks(uint32_t block_size){
    size_t blocks=fsd_cache_bytes()/block_size;
    if(blocks<64)blocks=64;
    if(blocks>CONFIG_BLOCK_DEV_CACHE_SIZE)blocks=CONFIG_BLOCK_DEV_CACHE_SIZE;
    return (uint32_t)blocks;
}
/* A new group's inode table, zeroed straight on the disk from the run buffer: nothing reads it until the transaction
 * that marks it zeroed commits, and the flush here puts the zeroes on the disk before that commit's first write. A
 * table journaled instead takes the queue twice over (journal, then home) in one transaction, more than a small queue
 * holds. Cached copies, read before the group was used, are zeroed too. */
int ext4_port_zero_blocks(struct ext4_blockdev *bdev,uint64_t block,uint32_t count){
    if(!q_on || ov_on || discarding || formatting || bdev->bdif->ph_bsize!=q_block)return -1;
    if(device_readonly)return EROFS;if(io_error)return io_error;
    uint64_t at=(block*bdev->lg_bsize+bdev->part_offset)/q_block;uint32_t n=count*(bdev->lg_bsize/q_block);
    for(uint32_t i=0;i<n;i++)if(q_find(at+i)>=0)return -1;
    for(uint32_t t=0;t<q_side_count;t++)if(q_side_lba[t]>=at && q_side_lba[t]<at+n)return -1;
    if(q_flight){int e=q_land();if(e)return e;}
    uint32_t per=q_run_bytes/q_block;memset(q_run,0,q_run_bytes);
    for(uint32_t done=0;done<n;){uint32_t w=n-done<per?n-done:per;int e=fsd_blocks(1,at+done,w,q_run);if(e)return io_error=e;done+=w;}
    int e=flush_device();if(e)return e;
    for(uint32_t i=0;i<count;i++){
        struct ext4_block b;
        if(ext4_bcache_find_get(bdev->bc,&b,block+i)){memset(b.data,0,bdev->lg_bsize);ext4_bcache_set_flag(b.buf,BC_UPTODATE);ext4_bcache_free(bdev->bc,&b);}
    }
    return 0;
}
static int q_covers(uint64_t at,uint32_t n){
    if(!q_on || !q_count)return 0;
    for(uint32_t i=0;i<n;i++)if(q_find(at+i)<0)return 0;
    return 1;
}
static int q_on_read(void *buf,uint64_t at,uint32_t n){
    if(q_count)for(uint32_t i=0;i<n;i++){int64_t s=q_find(at+i);if(s>=0)memcpy((unsigned char*)buf+i*(size_t)q_block,q_data+(size_t)s*q_block,q_block);}
    for(uint32_t t=0;t<q_side_count;t++)if(q_side_lba[t]>=at && q_side_lba[t]<at+n)memcpy((unsigned char*)buf+(q_side_lba[t]-at)*q_block,q_side_data[t],q_block);
    return 0;
}
/* The superblock's features against what this mount supports. `replay` is 1 before a read-only journal replay and 2
 * after it: the state is then whatever the interrupted session left, so only the orphan lists are checked, and the
 * replay must have cleared needs_recovery. */
static int check_superblock(const struct ext4_sblock *sb,int readonly,int replayed){
    if(to_le16(sb->magic)!=0xef53 || to_le32(sb->log_block_size)>2)return ENOTSUP;
    uint32_t compat=to_le32(sb->features_compatible),inc=to_le32(sb->features_incompatible),ro=to_le32(sb->features_read_only);
    /* A read-only mount reads what is there, as Linux does on a read-only device: an unclean state (a stop that never
     * unmounted, with the journal already checkpointed) or orphans waiting for cleanup (files deleted while open, by a
     * stop mid-session) don't stop it; the orphans stay for the next writable mount, which cleans them up. Refusing
     * left every read-only desktop unbootable after one unclean stop (hallow, 2026-11-14). Writable mounts use the
     * classic orphan chain. */
    if(compat&~(EXT4_FCOM_HAS_JOURNAL|EXT4_FCOM_EXT_ATTR|EXT4_FCOM_RESIZE_INODE|EXT4_FCOM_DIR_INDEX|0x1000u))return ENOTSUP;
    if(inc&~(EXT4_SUPPORTED_FINCOM|EXT4_FINCOM_RECOVER))return ENOTSUP;
    if(ro&~EXT4_SUPPORTED_FRO_COM)return ENOTSUP;
    if(replayed==2 && inc&EXT4_FINCOM_RECOVER)return EIO;
    if(!readonly && !(compat&EXT4_FCOM_HAS_JOURNAL))return ENOTSUP;
    return 0;
}
#include <ext4_mkfs.h>
/* Makes a new journaled ext4 filesystem on an empty dross partition, with lwext4's own mkfs, which writes every
 * metadata block itself, so what the partition held before can't be read as metadata. Refuses a device that holds
 * an ext4, APFS or HFS+ filesystem: formatting is only for a new, unused partition, or (with `replace`) over the one
 * ext4 filesystem the caller was named. */
int oscar_format(uint32_t block_size,uint64_t blocks,const char *label,const uint8_t uuid[16],int replace) {
    if(block_size>sizeof physical || block_size<512 || (block_size&(block_size-1)) || blocks*(uint64_t)block_size<(64u<<20))return EINVAL;
    unsigned char head[4096];int e=fsd_blocks(0,0,sizeof(head)/block_size,head);if(e)return e;
    /* `replace`: the caller checked the ext4 filesystem here is the one it was told to replace (fsd's %replace). */
    if(!replace && head[1024+56]==0x53 && head[1024+57]==0xef)return EEXIST;          /* ext2/3/4 */
    if(!memcmp(head+32,"NXSB",4) || !memcmp(head+32,"APSB",4))return EEXIST; /* APFS container or volume */
    if((head[1024]=='H' && (head[1025]=='+' || head[1025]=='X')))return EEXIST; /* HFS+ */
    io_error=0;device_readonly=0;
    iface=(struct ext4_blockdev_iface){.open=dev_open,.bread=dev_read,.bwrite=dev_write,.close=dev_close,.ph_bbuf=physical,.ph_bsize=block_size,.ph_bcnt=blocks};device.part_size=blocks*block_size;
    e=ext4_device_register(&device,"disk");if(e)return e;
    static struct ext4_fs fs;memset(&fs,0,sizeof fs);
    struct ext4_mkfs_info info;memset(&info,0,sizeof info);
    info.block_size=4096;info.journal=true;info.label=label;memcpy(info.uuid,uuid,16);
    /* A new filesystem nobody uses yet: its writes needn't each be flushed, only all of them before it is mounted. */
    formatting=1;e=ext4_mkfs(&fs,&device,&info,F_SET_EXT4);formatting=0;
    if(!e)e=flush_device();
    int u=ext4_device_unregister("disk");
    return e?e:u?u:io_error;
}
int oscar_mount(uint32_t block_size,uint64_t blocks,int readonly) {
    if(block_size>sizeof physical || block_size<512 || (block_size&(block_size-1))) return EINVAL;
    io_error=0;device_readonly=readonly;
    unsigned char bytes[4096];int e=fsd_blocks(0,0,sizeof(bytes)/block_size,bytes);if(e)return e;
    struct ext4_sblock *sb=(void*)(bytes+1024);
    if(readonly && to_le16(sb->magic)==0xef53 && to_le32(sb->features_incompatible)&EXT4_FINCOM_RECOVER){
        if(!(to_le32(sb->features_compatible)&EXT4_FCOM_HAS_JOURNAL))return EROFS;
        e=check_superblock(sb,1,1);if(e)return e;
        /* Replay into memory, then mount again over what it produced. */
        ov_block=block_size;ov_count=0;ov_on=1;
        iface=(struct ext4_blockdev_iface){.open=dev_open,.bread=dev_read,.bwrite=dev_write,.close=dev_close,.ph_bbuf=physical,.ph_bsize=block_size,.ph_bcnt=blocks};device.part_size=blocks*block_size;
        e=ext4_device_register(&device,"disk");if(e)return e;
        e=ext4_mount("disk","/",1);if(e)return e;
        e=ext4_recover("/");
        int u=ext4_umount("/");if(!e)e=u;
        if(e)return e;
        e=dev_read(&device,bytes,0,sizeof(bytes)/block_size);if(e)return e;
        e=check_superblock(sb,1,2);if(e)return e;
        return ext4_mount("disk","/",1);
    }
    e=check_superblock(sb,readonly,0);if(e)return e;
    iface=(struct ext4_blockdev_iface){.open=dev_open,.bread=dev_read,.bwrite=dev_write,.close=dev_close,.ph_bbuf=physical,.ph_bsize=block_size,.ph_bcnt=blocks};device.part_size=blocks*block_size;
    e=ext4_device_register(&device,"disk");if(e)return e;
    e=ext4_mount("disk","/",readonly);if(e)return e;
    if(!readonly) {
        e=ext4_recover("/");if(e && e!=ENOTSUP)return e;
        e=ext4_journal_start("/");
        if(!e){q_units=(1024u<<to_le32(sb->log_block_size))/block_size;e=queue_init(block_size);}
        if(!e){flush_device();q_on=!io_error;e=recover_orphans();}
        if(!e)e=oscar_checkpoint();
    }
    return e?e:io_error;
}
/* Starts a sync and returns without waiting for its flushes: it is done when its commit has landed (oscar_flight) and
 * the flush begun after that has finished. */
int oscar_sync_begin(void) { int e=oscar_end_run();if(e)return e;e=ext4_cache_flush("/");if(e)return e;if(q_on)return q_commit_begin(0,1);return flush_begin(); }
int oscar_sync(void) { int e=oscar_sync_begin();if(!e)e=q_land();if(!e){e=fsd_flush_wait();if(e)io_error=e;}return e?e:io_error; }
/* Whether anything waits for a commit (1) and for a checkpoint (2). */
int oscar_dirty(void) {
    if(!q_on)return 0;
    struct ext4_mountpoint *mp=ext4_get_mount("/");
    int unfinished=q_count!=0 || (mp && mp->fs.jbd_journal && !TAILQ_EMPTY(&mp->fs.jbd_journal->cp_queue));
    return (q_uncommitted||run_open?1:0)|(unfinished?2:0);
}
int oscar_unmount(void) {int e=oscar_end_run();if(e)return e;e=ext4_cache_flush("/");if(e)return e;e=oscar_checkpoint();if(e)return e;q_on=0;e=ext4_journal_stop("/");if(e)return e;return ext4_umount("/");}
struct oscar_stat { uint64_t size; uint32_t mode,uid,gid,mtime; };
int oscar_stat(const char *path,struct oscar_stat *s) {
    struct ext4_inode inode;int e=ext4_raw_inode_fill(path,0,&inode);if(e)return e;
    memset(s,0,sizeof *s);struct ext4_sblock *sb;e=ext4_get_sblock("/",&sb);if(e)return e;s->size=ext4_inode_get_size(sb,&inode);
    e=ext4_mode_get(path,&s->mode);if(e)return e;
    e=ext4_owner_get(path,&s->uid,&s->gid);if(e)return e;
    e=ext4_mtime_get(path,&s->mtime);return e?e:io_error;
}
int oscar_read(const char *path,uint64_t off,void *buf,size_t len,size_t *done) {
    ext4_file f;int e=ext4_fopen(&f,path,"r");if(e)return e;
    if(off>=ext4_fsize(&f)){*done=0;return ext4_fclose(&f);}
    e=ext4_fseek(&f,off,SEEK_SET);if(!e)e=ext4_fread(&f,buf,len,done);
    int end=ext4_fclose(&f);return e?e:end?end:io_error;
}
int oscar_write(const char *path,uint64_t off,const void *buf,size_t len,size_t *done) {
    ext4_file f;int e=ext4_fopen(&f,path,"r+");if(e)return e;
    if(off>ext4_fsize(&f)) {static const unsigned char zero[4096];uint64_t gap=off-ext4_fsize(&f);e=ext4_fseek(&f,ext4_fsize(&f),SEEK_SET);while(!e && gap){size_t n,w=gap>sizeof zero?sizeof zero:gap;e=ext4_fwrite(&f,zero,w,&n);if(!e && n!=w)e=EIO;gap-=n;}if(e){ext4_fclose(&f);return e;}}
    e=ext4_fseek(&f,off,SEEK_SET);if(!e)e=ext4_fwrite(&f,buf,len,done);
    int end=ext4_fclose(&f);return e?e:end?end:io_error;
}
static int grow(ext4_file *f,uint64_t size);
static int shrink(ext4_file *f,uint64_t size);
/* Nanoseconds of wall clock, or 0 if there isn't one. */
extern uint64_t fsd_now_ns(void);
static void put_time(struct ext4_sblock *sb,struct ext4_inode *i,uint32_t *low,uint32_t *extra,uint64_t ns) {
    uint64_t seconds=ns/1000000000ULL;*low=to_le32((uint32_t)seconds);
    if(ext4_get16(sb,inode_size)>=(uintptr_t)extra-(uintptr_t)i+4 && 128+ext4_inode_get_extra_isize(sb,i)>=(uintptr_t)extra-(uintptr_t)i+4)*extra=to_le32((uint32_t)(ns%1000000000ULL)<<2 | (uint32_t)(seconds>>32));
}
void ext4_port_changed(struct ext4_inode_ref *ref,bool data) {
    uint64_t now=fsd_now_ns();if(!now)return;
    struct ext4_inode *i=ref->inode;struct ext4_sblock *sb=&ref->fs->sb;
    /* A write in the same second changes nothing a program can act on, and spares journaling the inode for it. */
    if(data && !ref->dirty && to_le32(i->modification_time)==(uint32_t)(now/1000000000ULL))return;
    put_time(sb,i,&i->change_inode_time,&i->ctime_extra,now);
    if(data)put_time(sb,i,&i->modification_time,&i->mtime_extra,now);
    ref->dirty=true;
}
static int stamp_new(struct ext4_mountpoint *mp,const char *path) {
    uint64_t now=fsd_now_ns();if(!now)return 0;
    ext4_file f;int e=ext4_generic_open2(&f,path,O_RDONLY,EXT4_DE_UNKNOWN,NULL,NULL);if(e)return e;
    struct ext4_inode_ref ref;e=ext4_fs_get_inode_ref(&mp->fs,f.inode,&ref);if(e)return e;
    struct ext4_inode *i=ref.inode;struct ext4_sblock *sb=&mp->fs.sb;
    put_time(sb,i,&i->access_time,&i->atime_extra,now);put_time(sb,i,&i->modification_time,&i->mtime_extra,now);put_time(sb,i,&i->change_inode_time,&i->ctime_extra,now);
    ref.dirty=true;return ext4_fs_put_inode_ref(&ref);
}
/* A name, its mode, owner and times in one transaction: a crash leaves all of them or none. */
int oscar_create(const char *path,uint32_t mode,uint32_t uid,uint32_t gid) {
    if(io_error)return io_error;
    struct ext4_mountpoint *mp=ext4_get_mount(path);if(!mp)return ENOENT;
    int e=ext4_trans_start(mp);if(e)return e;
    ext4_trans_held=true;
    if((mode&0170000)==0040000)e=ext4_dir_mk(path);else if((mode&0170000)==0010000)e=ext4_mknod(path,EXT4_DE_FIFO,0);else if((mode&0170000)==0140000)e=ext4_mknod(path,EXT4_DE_SOCK,0);else {ext4_file f;e=ext4_fopen2(&f,path,O_WRONLY|O_CREAT|O_EXCL);if(!e)e=ext4_fclose(&f);}
    if(!e)e=ext4_mode_set(path,mode);
    if(!e)e=ext4_owner_set(path,uid,gid);
    if(!e)e=stamp_new(mp,path);
    ext4_trans_held=false;
    if(e)ext4_trans_abort(mp);else e=ext4_trans_stop(mp);
    return e?e:io_error;
}
int oscar_truncate(const char *path,uint64_t size) {if(io_error)return io_error;ext4_file f;int e=ext4_fopen(&f,path,"r+");if(e)return e;e=size>ext4_fsize(&f)?grow(&f,size):shrink(&f,size);int end=ext4_fclose(&f);return e?e:end?end:io_error;}
int oscar_remove(const char *path,int directory);
int oscar_rename(const char *path,const char *next,int directory);
int oscar_symlink(const char *path,const char *target) {
    if(io_error)return io_error;
    struct ext4_mountpoint *mp=ext4_get_mount(path);if(!mp)return ENOENT;
    int e=ext4_trans_start(mp);if(e)return e;
    ext4_trans_held=true;e=ext4_fsymlink(target,path);if(!e)e=stamp_new(mp,path);ext4_trans_held=false;
    if(e)ext4_trans_abort(mp);else e=ext4_trans_stop(mp);
    return e?e:io_error;
}
int oscar_statfs(uint64_t out[5]) {
    struct ext4_mount_stats stats;int e=ext4_mount_point_stats("/",&stats);if(e)return e;
    out[0]=stats.blocks_count;out[1]=stats.free_blocks_count;out[2]=stats.inodes_count;out[3]=stats.free_inodes_count;out[4]=stats.block_size;return io_error;
}
int oscar_readlink(const char *path,char *buf,size_t len,size_t *done) {int e=ext4_readlink(path,buf,len,done);return e?e:io_error;}
/* Directory iteration stays opaque to Rust. One server processes one request at a time. */
static ext4_dir dir;
int oscar_dir_open(const char *path) {return ext4_dir_open(&dir,path);}
/* Returns a value, not a pointer: GCC takes pointer returns in D0, Rust m68k returns them in A0. */
size_t oscar_dir_next(void) {return (size_t)(uintptr_t)ext4_dir_entry_next(&dir);}
uint64_t oscar_dir_tell(void) {return dir.next_off;}
int oscar_dir_close(void) {int e=ext4_dir_close(&dir);return e?e:io_error;}
int oscar_setattr(const char *path,uint32_t mode,uint32_t uid,uint32_t gid) {
    if(io_error)return io_error;int e=0;
    if(mode!=UINT32_MAX)e=ext4_mode_set(path,mode);
    if(!e && (uid!=UINT32_MAX || gid!=UINT32_MAX)) {
        uint32_t old_uid,old_gid;e=ext4_owner_get(path,&old_uid,&old_gid);
        if(!e)e=ext4_owner_set(path,uid==UINT32_MAX?old_uid:uid,gid==UINT32_MAX?old_gid:gid);
    }return e?e:io_error;
}
int oscar_times(const char *path,uint32_t flags,uint32_t atime,uint32_t mtime) {
    if(io_error)return io_error;int e=0;
    if(flags&1)e=ext4_atime_set(path,atime);
    if(!e && flags&2)e=ext4_mtime_set(path,mtime);
    return e?e:io_error;
}

/* Open identities are private to fsd. Each is owned by a separate channel, never
 * by a caller-supplied inode number. Inodes with no names stay on ext4's classic
 * orphan chain until the final open description closes. */
#define OSCAR_OPEN_MAX 8192
static struct { int used; ext4_file file; } opened[OSCAR_OPEN_MAX];
static int pins(uint32_t inode) {int n=0;for(unsigned i=0;i<OSCAR_OPEN_MAX;i++)if(opened[i].used && opened[i].file.inode==inode)n++;return n;}
static int journal_super(struct ext4_mountpoint *mp) { return ext4_sb_write_trans(mp->fs.bdev,&mp->fs.sb); }

static int add_orphan(struct ext4_mountpoint *mp,struct ext4_inode_ref *inode) {
    ext4_inode_set_del_time(inode->inode,ext4_get32(&mp->fs.sb,last_orphan));
    inode->dirty=true;ext4_set32(&mp->fs.sb,last_orphan,inode->index);return journal_super(mp);
}
static int detach_orphan(struct ext4_mountpoint *mp,uint32_t inode,uint32_t next) {
    uint32_t current=ext4_get32(&mp->fs.sb,last_orphan),limit=ext4_get32(&mp->fs.sb,inodes_count);
    if(current==inode){ext4_set32(&mp->fs.sb,last_orphan,next);return journal_super(mp);}
    for(uint32_t step=0;current && step<limit;step++) {
        struct ext4_inode_ref ref;int e=ext4_fs_get_inode_ref(&mp->fs,current,&ref);if(e)return e;
        uint32_t following=ext4_inode_get_del_time(ref.inode);
        if(following==inode){ext4_inode_set_del_time(ref.inode,next);ref.dirty=true;e=ext4_fs_put_inode_ref(&ref);return e;}
        e=ext4_fs_put_inode_ref(&ref);if(e)return e;current=following;
    }return EIO;
}
/* Truncating commits a transaction per CONFIG_MAX_TRUNCATE_SIZE, which for a large file is more than the journal and
 * the queue hold: room between them, as between requests. */
static int reap_inode(struct ext4_mountpoint *mp,uint32_t inode) {
    if(pins(inode))return 0;
    struct ext4_inode_ref sized;int e=ext4_fs_get_inode_ref(&mp->fs,inode,&sized);if(e)return e;
    uint64_t size=ext4_inode_get_size(&mp->fs.sb,sized.inode);ext4_fs_put_inode_ref(&sized);
    while(size){
        size-=size<CONFIG_MAX_TRUNCATE_SIZE?size:CONFIG_MAX_TRUNCATE_SIZE;
        e=ext4_trunc_inode(mp,inode,size);if(!e)e=oscar_maintain();if(e)return e;
    }
    e=ext4_trans_start(mp);if(e)return e;
    struct ext4_inode_ref ref;e=ext4_fs_get_inode_ref(&mp->fs,inode,&ref);if(e){ext4_trans_abort(mp);return e;}
    uint32_t next=ext4_inode_get_del_time(ref.inode);
    e=detach_orphan(mp,inode,next);
    if(!e){ext4_inode_set_del_time(ref.inode,UINT32_MAX);ref.dirty=true;e=ext4_fs_free_inode(&ref);}
    int end=ext4_fs_put_inode_ref(&ref);if(!e)e=end;
    if(e)ext4_trans_abort(mp);else e=ext4_trans_stop(mp);
    return e?e:io_error;
}
static int recover_orphans(void) {
    struct ext4_mountpoint *mp=ext4_get_mount("/");
    // Journal replay handles block zero specially; reread the head for 1 KiB blocks too.
    struct ext4_sblock disk_sb;int e=ext4_sb_read(mp->fs.bdev,&disk_sb);if(e)return e;
    mp->fs.sb.last_orphan=disk_sb.last_orphan;
    uint32_t limit=ext4_get32(&mp->fs.sb,inodes_count);
    for(uint32_t steps=0;ext4_get32(&mp->fs.sb,last_orphan);steps++) {
        if(steps>=limit)return EIO;
        uint32_t inode=ext4_get32(&mp->fs.sb,last_orphan);
        struct ext4_inode_ref ref;e=ext4_fs_get_inode_ref(&mp->fs,inode,&ref);if(e)return e;
        int live=ext4_inode_get_links_cnt(ref.inode)!=0;ext4_fs_put_inode_ref(&ref);
        if(live)return EIO;
        e=reap_inode(mp,inode);if(e)return e;
    }return 0;
}
static int remove_in_transaction(struct ext4_mountpoint *mp,const char *path,int directory,uint32_t *orphan) {
    ext4_file f;uint32_t parent_id,name_off;int e=ext4_generic_open2(&f,path,O_RDONLY,EXT4_DE_UNKNOWN,&parent_id,&name_off);if(e)return e;
    struct ext4_inode_ref parent,child;e=ext4_fs_get_inode_ref(&mp->fs,parent_id,&parent);if(e)return e;
    e=ext4_fs_get_inode_ref(&mp->fs,f.inode,&child);if(e){ext4_fs_put_inode_ref(&parent);return e;}
    int isdir=ext4_inode_is_type(&mp->fs.sb,child.inode,EXT4_INODE_MODE_DIRECTORY);
    if(isdir!=directory)e=directory?ENOTDIR:EISDIR;
    bool goal;int len=ext4_path_check(path+name_off,&goal);
    if(!e)e=ext4_unlink(mp,&parent,&child,path+name_off,len);
    if(!e && isdir){ext4_inode_set_links_cnt(child.inode,0);child.dirty=true;}
    if(!e && !ext4_inode_get_links_cnt(child.inode)){e=add_orphan(mp,&child);if(!e)*orphan=child.index;}
    int end=ext4_fs_put_inode_ref(&child);if(!e)e=end;end=ext4_fs_put_inode_ref(&parent);if(!e)e=end;return e;
}
int oscar_remove(const char *path,int directory) {
    if(!strcmp(path,"/"))return 16;
    struct ext4_mountpoint *mp=ext4_get_mount(path);if(!mp)return ENOENT;if(mp->fs.read_only)return EROFS;if(io_error)return io_error;
    uint32_t orphan=0,old_head=mp->fs.sb.last_orphan;int e=ext4_trans_start(mp);if(e)return e;
    e=remove_in_transaction(mp,path,directory,&orphan);
    if(e){ext4_trans_abort(mp);mp->fs.sb.last_orphan=old_head;}else e=ext4_trans_stop(mp);
    if(!e && orphan)e=reap_inode(mp,orphan);return e?e:io_error;
}
int oscar_rename(const char *path,const char *next,int directory) {
    if(!strcmp(path,"/") || !strcmp(next,"/"))return 16;
    (void)directory;struct ext4_mountpoint *mp=ext4_get_mount(path);if(!mp)return ENOENT;if(mp->fs.read_only)return EROFS;if(io_error)return io_error;
    ext4_file source,target;uint32_t parent_id,name_off;
    int e=ext4_generic_open2(&source,path,O_RDONLY,EXT4_DE_UNKNOWN,&parent_id,&name_off);if(e)return e;
    int found=ext4_generic_open2(&target,next,O_RDONLY,EXT4_DE_UNKNOWN,NULL,NULL);
    if(found && found!=ENOENT)return found;if(!found && target.inode==source.inode)return 0;
    struct ext4_inode_ref parent,child;e=ext4_fs_get_inode_ref(&mp->fs,parent_id,&parent);if(e)return e;
    e=ext4_fs_get_inode_ref(&mp->fs,source.inode,&child);if(e){ext4_fs_put_inode_ref(&parent);return e;}
    int isdir=ext4_inode_is_type(&mp->fs.sb,child.inode,EXT4_INODE_MODE_DIRECTORY);
    uint32_t orphan=0,old_head=mp->fs.sb.last_orphan;e=ext4_trans_start(mp);
    if(!e && !found)e=remove_in_transaction(mp,next,isdir,&orphan);
    if(!e)e=ext4_create_hardlink(next,&child,true);
    if(!e)e=ext4_remove_orig_reference(path,name_off,&parent,&child);
    int end=ext4_fs_put_inode_ref(&child);if(!e)e=end;end=ext4_fs_put_inode_ref(&parent);if(!e)e=end;
    if(e){ext4_trans_abort(mp);mp->fs.sb.last_orphan=old_head;}else e=ext4_trans_stop(mp);
    if(!e && orphan)e=reap_inode(mp,orphan);return e?e:io_error;
}
int oscar_link(const char *path,const char *next){if(io_error)return io_error;struct ext4_inode inode;int e=ext4_raw_inode_fill(path,NULL,&inode);if(e)return e;if(ext4_inode_get_links_cnt(&inode)==UINT16_MAX)return 31;e=ext4_flink(path,next);return e?e:io_error;}

struct oscar_info {uint64_t inode,size,atime,mtime,ctime;uint32_t mode,uid,gid,links;};
static uint64_t decode_time(struct ext4_sblock *sb,struct ext4_inode *inode,uint32_t low,uint32_t extra,unsigned offset) {
    uint64_t seconds=to_le32(low),ns=0;
    if(ext4_get16(sb,inode_size)>=offset+4 && 128+ext4_inode_get_extra_isize(sb,inode)>=offset+4){uint32_t value=to_le32(extra);seconds|=(uint64_t)(value&3)<<32;ns=value>>2;}
    return seconds*1000000000ULL+ns;
}
static int inode_info(struct ext4_mountpoint *mp,uint32_t inode,struct oscar_info *info) {
    struct ext4_inode_ref ref;int e=ext4_fs_get_inode_ref(&mp->fs,inode,&ref);if(e)return e;
    struct ext4_inode *i=ref.inode;struct ext4_sblock *sb=&mp->fs.sb;
    *info=(struct oscar_info){.inode=inode,.size=ext4_inode_get_size(sb,i),.mode=ext4_inode_get_mode(sb,i),.uid=ext4_inode_get_uid(i),.gid=ext4_inode_get_gid(i),.links=ext4_inode_get_links_cnt(i),
        .atime=decode_time(sb,i,i->access_time,i->atime_extra,offsetof(struct ext4_inode,atime_extra)),
        .mtime=decode_time(sb,i,i->modification_time,i->mtime_extra,offsetof(struct ext4_inode,mtime_extra)),
        .ctime=decode_time(sb,i,i->change_inode_time,i->ctime_extra,offsetof(struct ext4_inode,ctime_extra))};
    return ext4_fs_put_inode_ref(&ref);
}
int oscar_inode_info(uint32_t inode,struct oscar_info *info){struct ext4_mountpoint *mp=ext4_get_mount("/");return mp?inode_info(mp,inode,info):ENOENT;}
int oscar_info(const char *path,struct oscar_info *info){ext4_file f;int e=ext4_generic_open2(&f,path,O_RDONLY,EXT4_DE_UNKNOWN,NULL,NULL);return e?e:inode_info(f.mp,f.inode,info);}
/* Descriptors carry the mount they belong to, so one from before a remount can't reach a file opened since. */
static int fd_mount;
#define FD_OF(i) ((int)(i)+1+fd_mount*(OSCAR_OPEN_MAX+1))
int oscar_open(const char *path,int flags,int *fd){for(unsigned i=0;i<OSCAR_OPEN_MAX;i++)if(!opened[i].used){int e=ext4_generic_open2(&opened[i].file,path,flags&3,EXT4_DE_UNKNOWN,NULL,NULL);if(e)return e;opened[i].used=1;*fd=FD_OF(i);return 0;}return EMFILE;}
static ext4_file *file_of(int fd){int i=fd-FD_OF(0);if(i<0 || i>=OSCAR_OPEN_MAX || !opened[i].used)return NULL;return &opened[i].file;}
int oscar_close(int fd){oscar_end_run();ext4_file *f=file_of(fd);if(!f)return EBADF;struct ext4_mountpoint *mp=f->mp;uint32_t inode=f->inode;opened[fd-FD_OF(0)].used=0;ext4_fclose(f);struct oscar_info info;int e=inode_info(mp,inode,&info);if(!e && !info.links)e=reap_inode(mp,inode);return e?e:io_error;}
/* The disk left and came back. What this mount holds in memory describes a past the disk never saw: drop it, and mount
 * what the disk has, replaying its journal as after a power cut. Open files are gone and their descriptors stop working. */
int oscar_remount(uint32_t block_size,uint64_t blocks,int readonly) {
    discarding=1;io_error=0;q_flight=0;
    oscar_end_run();
    q_on=0;
    if(!readonly)ext4_journal_stop("/");
    int e=ext4_umount("/");
    q_count=0; /* Reads see the queue, and its blocks are part of what's dropped. */
    ext4_device_unregister("disk");
    for(unsigned i=0;i<OSCAR_OPEN_MAX;i++)opened[i].used=0;
    fd_mount++;discarding=0;
    return e?e:oscar_mount(block_size,blocks,readonly);
}
/* A description of a regular file by its inode number, for a run of fsd taking over the open files of the run before
 * it, which stopped and unmounted the disk cleanly: only a file that still has a name (one unlinked while open was
 * reaped at that stop), so nothing here can bring back an inode that has been freed or reused. */
int oscar_open_inode(uint32_t inode,int flags,int *fd){
    struct ext4_mountpoint *mp=ext4_get_mount("/");if(!mp)return ENOENT;
    if(inode<1 || inode>ext4_get32(&mp->fs.sb,inodes_count))return ESTALE;
    struct oscar_info info;int e=inode_info(mp,inode,&info);if(e)return e;
    if((info.mode&0xF000)!=0x8000 || !info.links)return ESTALE;
    if(mp->fs.read_only && (flags&3))return EROFS;
    for(unsigned i=0;i<OSCAR_OPEN_MAX;i++)if(!opened[i].used){
        opened[i].file=(ext4_file){.mp=mp,.inode=inode,.flags=(uint32_t)(flags&3),.fsize=info.size,.fpos=0};
        opened[i].used=1;*fd=FD_OF(i);return 0;}
    return EMFILE;
}
/* A second, read-write description of a file: fsd's own, for the memory it keeps of it. */
int oscar_dup(int fd,int *copy){ext4_file *f=file_of(fd);if(!f)return EBADF;for(unsigned i=0;i<OSCAR_OPEN_MAX;i++)if(!opened[i].used){opened[i].file=*f;opened[i].file.flags=O_RDWR;opened[i].used=1;*copy=FD_OF(i);return 0;}return EMFILE;}
int oscar_fd_info(int fd,struct oscar_info *info){ext4_file *f=file_of(fd);return f?inode_info(f->mp,f->inode,info):EBADF;}
int oscar_fd_read(int fd,uint64_t off,void *data,size_t len,size_t *done){ext4_file *f=file_of(fd);if(!f)return EBADF;if((f->flags&3)==O_WRONLY)return EBADF;struct oscar_info i;int e=inode_info(f->mp,f->inode,&i);if(e)return e;f->fsize=i.size;if(off>=i.size){*done=0;return 0;}e=ext4_fseek(f,off,SEEK_SET);if(!e)e=ext4_fread(f,data,len,done);return e?e:io_error;}
/* A run of writes to open files shares a transaction, ended by oscar_end_run. Nothing else may join one: a call that fails
 * can abort its transaction, which would take the run's metadata with it. */
int oscar_end_run(void){
    if(!run_open)return io_error;
    run_open=0;ext4_trans_held=false;
    struct ext4_mountpoint *mp=ext4_get_mount("/");
    int e=mp?ext4_trans_stop(mp):EIO;return e?e:io_error;
}
int oscar_fd_write(int fd,uint64_t off,const void *data,size_t len,size_t *done,uint64_t *end){ext4_file *f=file_of(fd);if(!f)return EBADF;if((f->flags&3)==O_RDONLY)return EBADF;if(io_error)return io_error;
    if(q_on && !run_open){int t=ext4_trans_start(f->mp);if(t)return t;ext4_trans_held=true;run_open=1;}
    struct oscar_info i;int e=inode_info(f->mp,f->inode,&i);if(e)return e;f->fsize=i.size;if(off==UINT64_MAX)off=i.size;
    if(off>i.size)e=grow(f,off);
    if(!e)e=ext4_fseek(f,off,SEEK_SET);if(!e)e=ext4_fwrite(f,data,len,done);*end=off+*done;
    /* Some of it went in: a short count, and the next write meets whatever stopped this one. */
    if(e && *done && !io_error)e=0;
    return e?e:io_error;}
static int shrink(ext4_file *f,uint64_t size){
    int e=0;
    /* As in reap_inode. */
    for(uint64_t at=f->fsize;at>size;){
        at-=at-size<CONFIG_MAX_TRUNCATE_SIZE?at-size:CONFIG_MAX_TRUNCATE_SIZE;
        e=ext4_ftruncate(f,at);if(!e)e=oscar_maintain();if(e)return e;
    }
    struct ext4_mountpoint *mp=f->mp;e=ext4_trans_start(mp);if(e)return e;
    struct ext4_inode_ref ref;e=ext4_fs_get_inode_ref(&mp->fs,f->inode,&ref);
    if(!e){ext4_port_changed(&ref,true);e=ext4_fs_put_inode_ref(&ref);}
    if(e)ext4_trans_abort(mp);else e=ext4_trans_stop(mp);
    return e?e:io_error;
}
/* Growing a file only sets its size: the new blocks are holes, which read as zeroes, so this takes no time however large. */
static int grow(ext4_file *f,uint64_t size){
    struct ext4_mountpoint *mp=f->mp;if(io_error)return io_error;
    /* The old last block goes on past the old end with whatever it held: that is file now, and must be zero. */
    uint32_t bs=ext4_sb_get_block_size(&mp->fs.sb);uint64_t old=f->fsize;
    if(old%bs){
        static const unsigned char zero[4096];size_t n=0,w=bs-old%bs;if(w>size-old)w=size-old;
        int z=ext4_fseek(f,old,SEEK_SET);if(!z)z=ext4_fwrite(f,zero,w,&n);if(!z && n!=w)z=EIO;if(z)return z;
        if(old+w==size)return io_error;
    }
    int e=ext4_trans_start(mp);if(e)return e;
    struct ext4_inode_ref ref;e=ext4_fs_get_inode_ref(&mp->fs,f->inode,&ref);
    if(!e){ext4_inode_set_size(ref.inode,size);ref.dirty=true;ext4_port_changed(&ref,true);e=ext4_fs_put_inode_ref(&ref);}
    if(e)ext4_trans_abort(mp);else e=ext4_trans_stop(mp);
    if(!e)f->fsize=size;return e?e:io_error;
}
int oscar_fd_truncate(int fd,uint64_t size){oscar_end_run();ext4_file *f=file_of(fd);if(!f)return EBADF;if((f->flags&3)==O_RDONLY)return EBADF;struct oscar_info i;int e=inode_info(f->mp,f->inode,&i);if(e)return e;f->fsize=i.size;if(size>i.size)return grow(f,size);if(size==i.size)return io_error;return shrink(f,size);}
int oscar_fd_setattr(int fd,uint32_t mode,uint32_t uid,uint32_t gid){oscar_end_run();ext4_file *f=file_of(fd);if(!f)return EBADF;if(f->mp->fs.read_only)return EROFS;if(io_error)return io_error;int e=ext4_trans_start(f->mp);if(e)return e;struct ext4_inode_ref ref;e=ext4_fs_get_inode_ref(&f->mp->fs,f->inode,&ref);if(!e){if(mode!=UINT32_MAX)ext4_inode_set_mode(&f->mp->fs.sb,ref.inode,mode);if(uid!=UINT32_MAX)ext4_inode_set_uid(ref.inode,uid);if(gid!=UINT32_MAX)ext4_inode_set_gid(ref.inode,gid);ref.dirty=true;e=ext4_fs_put_inode_ref(&ref);}if(e)ext4_trans_abort(f->mp);else e=ext4_trans_stop(f->mp);return e?e:io_error;}
int oscar_fd_times(int fd,uint32_t flags,uint64_t atime,uint64_t mtime){oscar_end_run();ext4_file *f=file_of(fd);if(!f)return EBADF;if(f->mp->fs.read_only)return EROFS;if(io_error)return io_error;int e=ext4_trans_start(f->mp);if(e)return e;struct ext4_inode_ref ref;e=ext4_fs_get_inode_ref(&f->mp->fs,f->inode,&ref);if(!e){struct ext4_inode *i=ref.inode;
    uint64_t times[2]={atime,mtime};unsigned offsets[2]={offsetof(struct ext4_inode,atime_extra),offsetof(struct ext4_inode,mtime_extra)};
    for(unsigned n=0;n<2 && !e;n++)if(flags&(1u<<n)){uint64_t seconds=times[n]/1000000000ULL;uint32_t ns=times[n]%1000000000ULL;int extra=ext4_get16(&f->mp->fs.sb,inode_size)>=offsets[n]+4 && 128+ext4_inode_get_extra_isize(&f->mp->fs.sb,i)>=offsets[n]+4;if(seconds>>34 || (!extra && (ns || seconds>>32)))e=ENOTSUP;}
    if(!e)for(unsigned n=0;n<2;n++)if(flags&(1u<<n)){uint64_t seconds=times[n]/1000000000ULL;uint32_t ns=times[n]%1000000000ULL;int extra=ext4_get16(&f->mp->fs.sb,inode_size)>=offsets[n]+4 && 128+ext4_inode_get_extra_isize(&f->mp->fs.sb,i)>=offsets[n]+4;uint32_t value=to_le32(ns<<2 | (seconds>>32));if(n==0){i->access_time=to_le32(seconds);if(extra)i->atime_extra=value;}else{i->modification_time=to_le32(seconds);if(extra)i->mtime_extra=value;}ref.dirty=true;}
    int end=ext4_fs_put_inode_ref(&ref);if(!e)e=end;}if(e)ext4_trans_abort(f->mp);else e=ext4_trans_stop(f->mp);return e?e:io_error;}
