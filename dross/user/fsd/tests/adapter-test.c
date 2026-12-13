/* Disposable-image test of the same adapter linked into native fsd. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <errno.h>
#include <assert.h>
static int disk,failed,flush_failed,flush_pending;
static long stop_after=-1,writes,flushes;
extern void oscar_flush_failed(int);
/* As in fsd: a flush begun is done before the next command, or when waited for. */
int fsd_flush_wait(void) {if(!flush_pending)return 0;flush_pending=0;return flush_failed || fsync(disk)?EIO:0;}
int fsd_flush_begin(void) {flushes++;int e=fsd_flush_wait();if(e)oscar_flush_failed(e);else flush_pending=1;return e;}
/* What reached the device, as fsd's block requests would: requests and 512-byte sectors, by direction. */
static long requests[2],sectors[2],largest[2];
int fsd_blocks(int write,uint64_t at,uint32_t count,void *buf) {
    requests[write!=0]++;sectors[write!=0]+=count;if(count>largest[write!=0])largest[write!=0]=count;
    int e=fsd_flush_wait();if(e){oscar_flush_failed(e);return e;}
    if(write && failed)return EIO;
    size_t len=(size_t)count*512;
    if(write && stop_after>=0){if(getenv("TRACE_WRITES"))fprintf(stderr,"write %ld at %llu count %u\n",writes,(unsigned long long)at,count);if(writes++==stop_after)_exit(77);}
    ssize_t done=write?pwrite(disk,buf,len,at*512):pread(disk,buf,len,at*512);
    if(done!=(ssize_t)len){if(write)failed=1;return EIO;}return 0;
}
void fsd_integrity(const char *file,unsigned line){fprintf(stderr,"metadata checksum failed at %s:%u\n",file,line);}
void *fsd_queue_memory(size_t bytes) {return calloc(1,bytes);}
/* fsd's is from the machine's memory; QUEUE_BYTES gives a small machine's (2 MiB on the 112 MB VAIO). */
size_t fsd_queue_bytes(void) {const char *s=getenv("QUEUE_BYTES");return s?strtoul(s,0,0):32u<<20;}
/* CACHE_BYTES gives a small machine's metadata cache (fsd_cache_bytes: 1.75 MiB on the 112 MB VAIO); otherwise all of
 * CONFIG_BLOCK_DEV_CACHE_SIZE. */
size_t fsd_cache_bytes(void) {const char *s=getenv("CACHE_BYTES");return s?strtoul(s,0,0):(size_t)-1;}
uint64_t fsd_now_ns(void) {return 1793750000000000000ULL;}
extern void ext4_dmask_set(uint32_t);
extern int oscar_error(void);
extern int oscar_mount(uint32_t,uint64_t,int),oscar_unmount(void),oscar_sync(void),oscar_sync_begin(void),oscar_flight(void),oscar_land(void),oscar_checkpoint_begin(void);
extern int oscar_create(const char*,uint32_t,uint32_t,uint32_t),oscar_write(const char*,uint64_t,const void*,size_t,size_t*),oscar_read(const char*,uint64_t,void*,size_t,size_t*),oscar_rename(const char*,const char*,int),oscar_remove(const char*,int),oscar_truncate(const char*,uint64_t);
struct oscar_stat { uint64_t size; uint32_t mode,uid,gid,mtime; };
extern int oscar_stat(const char*,struct oscar_stat*);
struct oscar_info {uint64_t inode,size,atime,mtime,ctime;uint32_t mode,uid,gid,links;};
extern int oscar_open(const char*,int,int*),oscar_close(int),oscar_link(const char*,const char*),oscar_fd_info(int,struct oscar_info*),oscar_fd_read(int,uint64_t,void*,size_t,size_t*),oscar_fd_write(int,uint64_t,const void*,size_t,size_t*,uint64_t*),oscar_fd_times(int,uint32_t,uint64_t,uint64_t);
static void ok(int e){if(e){fprintf(stderr,"adapter errno: %d\n",e);exit(1);}}
extern int oscar_maintain(void),oscar_fd_truncate(int,uint64_t);
/* A file with holes, against a copy in memory: writes of any size anywhere, truncation, growth. Everything must read back. */
static void sparse_model(unsigned seed){
    enum {SIZE=2<<20};static unsigned char model[SIZE],data[SIZE],back[1<<16];unsigned long long size=0;srand(seed);
    int fd,other;ok(oscar_create("/sparse",0100644,0,0));ok(oscar_open("/sparse",2,&fd));ok(oscar_create("/other",0100644,0,0));ok(oscar_open("/other",2,&other));
    size_t n;uint64_t end;
    for(unsigned k=0;k<6000;k++){
        oscar_maintain();
        unsigned r=rand()%100;
        if(r<70){
            /* A write, from a byte to several blocks, often aligned, within or across the end. */
            size_t len=rand()%3?1+rand()%512:4096*(1+rand()%12);unsigned long long off=rand()%2?(rand()%(SIZE/4096))*4096ull:(rand()%(SIZE/512))*512ull;
            if(off+len>SIZE)off=SIZE-len;
            for(size_t i=0;i<len;i++)data[i]=(unsigned char)(k*31+i);
            ok(oscar_fd_write(fd,off,data,len,&n,&end));assert(n==len);
            memcpy(model+off,data,len);if(off+len>size)size=off+len;
        }else if(r<85){
            /* Another file takes blocks in between, so that allocations aren't all neighbours. */
            ok(oscar_fd_write(other,UINT64_MAX,data,1+rand()%8192,&n,&end));
        }else if(r<93){
            unsigned long long next=rand()%(SIZE+1);
            ok(oscar_fd_truncate(fd,next));
            if(next<size)memset(model+next,0,size-next);
            size=next;
        }else{
            unsigned long long next=rand()%(SIZE+1);if(next<size)next=size;
            ok(oscar_fd_truncate(fd,next));size=next;
        }
        if(k%500==499)ok(oscar_sync());
        if(k%250==0 || k==5999){
            struct oscar_info info;ok(oscar_fd_info(fd,&info));assert(info.size==size);
            for(unsigned long long at=0;at<size;at+=n){size_t want=size-at<sizeof back?size-at:sizeof back;ok(oscar_fd_read(fd,at,back,want,&n));assert(n==want);if(memcmp(back,model+at,want)){fprintf(stderr,"seed %u op %u: differs near %llu\n",seed,k,at);exit(1);}}
        }
    }
    ok(oscar_close(fd));ok(oscar_close(other));
}
/* Runs of blocks: across groups, into used blocks, up to a full disk with extents still to insert. */
static unsigned char run_byte(uint64_t at,unsigned seed){return (unsigned char)(at/4096*31+at%4096+seed);}
static void run_write(const char *path,uint64_t size,size_t chunk,unsigned seed){
    static unsigned char data[1<<26];assert(chunk<=sizeof data);
    int fd;ok(oscar_create(path,0100644,0,0));ok(oscar_open(path,2,&fd));
    for(uint64_t at=0;at<size;at+=chunk){size_t want=size-at<chunk?size-at:chunk,n,i;uint64_t end;for(i=0;i<want;i++)data[i]=run_byte(at+i,seed);ok(oscar_fd_write(fd,at,data,want,&n,&end));assert(n==want);}
    ok(oscar_close(fd));
}
static void run_verify(const char *path,uint64_t size,unsigned seed){
    static unsigned char back[1<<20];int fd;ok(oscar_open(path,0,&fd));
    struct oscar_info info;ok(oscar_fd_info(fd,&info));assert(info.size==size);
    for(uint64_t at=0;at<size;){size_t n,want=size-at<sizeof back?size-at:sizeof back;ok(oscar_fd_read(fd,at,back,want,&n));assert(n==want);for(size_t i=0;i<n;i++)assert(back[i]==run_byte(at+i,seed));at+=n;}
    ok(oscar_close(fd));
}
static void runs_model(uint32_t block){
    /* Longer than a group at 1 KiB blocks, so runs stop at group ends. */
    run_write("/run-big",30<<20,64<<10,1);
    /* Every other block used, so each run stops at once. */
    char path[64];int files=1500;
    for(int i=0;i<files;i++){snprintf(path,sizeof path,"/cb-%d",i);run_write(path,block,block,2);}
    for(int i=0;i<files;i+=2){snprintf(path,sizeof path,"/cb-%d",i);ok(oscar_remove(path,0));}
    run_write("/run-frag",(uint64_t)files/2*block+(2<<20),1<<20,3);
    ok(oscar_sync());
    run_verify("/run-big",30<<20,1);run_verify("/run-frag",(uint64_t)files/2*block+(2<<20),3);
    /* Fill the disk through fragments, so that extents still need blocks of their own when it runs out. */
    static unsigned char data[1<<20];memset(data,7,sizeof data);
    int fd;ok(oscar_create("/run-full",0100644,0,0));ok(oscar_open("/run-full",2,&fd));
    uint64_t at=0;int e=0;
    while(!e){size_t n=0;uint64_t end;e=oscar_fd_write(fd,at,data,sizeof data,&n,&end);at+=n;if(!e && n<sizeof data)e=ENOSPC;}
    assert(e==ENOSPC);assert(oscar_error()==0);ok(oscar_close(fd));ok(oscar_sync());
    ok(oscar_open("/run-full",0,&fd));struct oscar_info info;ok(oscar_fd_info(fd,&info));assert(info.size==at);
    for(uint64_t r=0;r<at;){size_t n,want=at-r<sizeof data?at-r:sizeof data;ok(oscar_fd_read(fd,r,data,want,&n));assert(n==want);for(size_t i=0;i<n;i++)assert(data[i]==7);r+=n;}
    ok(oscar_close(fd));
    /* Room again: truncating and removing give every block back, which e2fsck checks after this. */
    ok(oscar_remove("/run-full",0));ok(oscar_sync());
    run_write("/run-again",1<<20,1<<20,4);run_verify("/run-again",1<<20,4);
    printf("runs at %u-byte blocks: ok\n",block);
}
/* A run taken, then no room for the extent tree's new block: the run must go back. At 1 KiB blocks a leaf holds 84 extents. */
extern int oscar_statfs(uint64_t *out);
static void run_insert_fails(void){
    static unsigned char block[1024];int a,b,filler;size_t n;uint64_t end,stats[8];
    ok(oscar_create("/split-a",0100644,0,0));ok(oscar_open("/split-a",2,&a));
    ok(oscar_create("/split-b",0100644,0,0));ok(oscar_open("/split-b",2,&b));
    uint64_t at=0;
    /* Turn about, so that each block of a is an extent of its own. */
    for(;at<84;at++){ok(oscar_fd_write(a,at*1024,block,1024,&n,&end));ok(oscar_fd_write(b,at*1024,block,1024,&n,&end));}
    ok(oscar_sync());
    ok(oscar_create("/split-filler",0100644,0,0));ok(oscar_open("/split-filler",2,&filler));
    uint64_t filled=0;
    for(;;){ok(oscar_statfs(stats));if(stats[1]<=3)break;ok(oscar_fd_write(filler,filled,block,1024,&n,&end));assert(n==1024);filled+=1024;if(filled%(1<<20)==0)ok(oscar_sync());}
    ok(oscar_sync());
    uint64_t free_before=stats[1];assert(free_before==3);
    static unsigned char three[3072];n=0;
    int e=oscar_fd_write(a,at*1024,three,sizeof three,&n,&end);
    assert(e==ENOSPC&&n==0);assert(oscar_error()==0);
    ok(oscar_statfs(stats));assert(stats[1]==free_before);
    ok(oscar_close(a));ok(oscar_close(b));ok(oscar_close(filler));
    puts("extent insert failed after a run: every block back");
}
uint32_t oscar_replayed_blocks(void);
int oscar_format(uint32_t block_size,uint64_t blocks,const char *label,const uint8_t uuid[16],int replace);
int main(int argc,char **argv){
    assert(argc>=3);disk=open(argv[1],O_RDWR);assert(disk>=0);struct stat st;assert(!fstat(disk,&st));
    /* A new dross partition: lwext4's mkfs over whatever was there, then an ordinary writable session. */
    if(!strcmp(argv[2],"format")){
        static const uint8_t uuid[16]={0x54,0x27,0xc8,0x68,0x97,0xce,0x40,0xd8,0x8a,0xda,0x0c,0xab,0x94,0xb3,0x57,0x36};
        ok(oscar_format(512,st.st_size/512,"dross-data",uuid,0));
        printf("format requests: %ld writes (%ld KiB, largest %ld KiB), %ld reads (%ld KiB), %ld flushes\n",requests[1],sectors[1]/2,largest[1]/2,requests[0],sectors[0]/2,flushes);
        ok(oscar_mount(512,st.st_size/512,0));
        size_t n;ok(oscar_create("/home",0040755,0,0));ok(oscar_create("/home/note",0100644,0,0));
        ok(oscar_write("/home/note",0,"formatted by fsd",16,&n));assert(n==16);
        ok(oscar_sync());ok(oscar_unmount());puts("format: new filesystem mounted, written and unmounted");return 0;
    }
    if(!strcmp(argv[2],"format-refuse")){
        static const uint8_t uuid[16]={1};
        assert(oscar_format(512,st.st_size/512,"dross-data",uuid,0)==EEXIST);puts("format: existing filesystem refused");return 0;
    }
    /* fsd's %replace: the caller named this filesystem, so mkfs goes over it, and the new one mounts empty. */
    if(!strcmp(argv[2],"format-replace")){
        static const uint8_t uuid[16]={0x1f,0xe5,0x68,0xc6,0xa6,0x7c,0x41,0xf2,0xb5,0x72,0xc2,0x0e,0x9a,0x12,0xf5,0x82};
        ok(oscar_format(512,st.st_size/512,"dross-data",uuid,1));
        ok(oscar_mount(512,st.st_size/512,1));
        struct oscar_stat gone;assert(oscar_stat("/home/note",&gone)==ENOENT);
        ok(oscar_unmount());puts("format: replaced, and the new filesystem is empty");return 0;
    }
    if(!strcmp(argv[2],"seed") || !strcmp(argv[2],"posix"))ext4_dmask_set(UINT32_MAX);
    int e=oscar_mount(512,st.st_size/512,(!strcmp(argv[2],"readonly") || !strcmp(argv[2],"readonly-orphans") || !strcmp(argv[2],"large") || !strcmp(argv[2],"seed") || !strcmp(argv[2],"integrity") || !strcmp(argv[2],"replay-readonly")));
    /* The retained-mount S3 barrier: a dirty open description, first a full
     * sync then a checkpoint and the last device flush. No unmount/reopen. */
    if(!strcmp(argv[2],"sleep-barrier")){
        extern int oscar_checkpoint(void),oscar_dirty(void);
        ok(e);ok(oscar_create("/held",0100600,0,0));
        int fd;ok(oscar_open("/held",O_RDWR,&fd));
        size_t n;uint64_t end;ok(oscar_fd_write(fd,0,"before",6,&n,&end));assert(n==6);
        ok(oscar_sync());ok(oscar_checkpoint());ok(fsd_flush_wait());
        assert(!oscar_dirty() && !oscar_flight() && !flush_pending);
        char buf[12];ok(oscar_fd_write(fd,6," after",6,&n,&end));
        ok(oscar_fd_read(fd,0,buf,sizeof buf,&n));assert(n==12 && !memcmp(buf,"before after",12));
        ok(oscar_close(fd));ok(oscar_sync());ok(oscar_unmount());puts("sleep barrier: drained, open description retained");return 0;
    }
    if(!strcmp(argv[2],"directory-rename")){
        ok(e);ok(oscar_create("/left",0040700,0,0));ok(oscar_create("/right",0040700,0,0));
        ok(oscar_create("/left/child",0040700,0,0));ok(oscar_create("/left/child/payload",0100600,0,0));
        size_t n;ok(oscar_write("/left/child/payload",0,"moved",5,&n));assert(n==5);
        ok(oscar_rename("/left/child","/right/child",1));
        char data[8];ok(oscar_read("/right/child/payload",0,data,sizeof data,&n));assert(n==5 && !memcmp(data,"moved",5));
        struct oscar_stat gone;assert(oscar_stat("/left/child",&gone)==ENOENT);
        ok(oscar_sync());ok(oscar_unmount());puts("directory rename: payload and new parent intact");return 0;
    }
    /* A restarted fsd taking over open files (README.md, "Restarting"): after a clean unmount and a new mount, a named
     * regular file opens by its inode and reads and writes as before; a directory, a freed inode and one out of range
     * are refused. */
    if(!strcmp(argv[2],"open-inode")){
        extern int oscar_open_inode(uint32_t,int,int*),oscar_inode_info(uint32_t,struct oscar_info*);
        ok(e);ok(oscar_create("/kept",0100644,0,0));ok(oscar_create("/gone",0100644,0,0));ok(oscar_create("/dir",0040755,0,0));
        int fd;ok(oscar_open("/kept",2,&fd));size_t n;uint64_t end;ok(oscar_fd_write(fd,0,"before",6,&n,&end));
        struct oscar_info kept,gone,dir;ok(oscar_fd_info(fd,&kept));ok(oscar_close(fd));
        ok(oscar_open("/gone",0,&fd));ok(oscar_fd_info(fd,&gone));ok(oscar_close(fd));
        ok(oscar_open("/dir",0,&fd));ok(oscar_fd_info(fd,&dir));ok(oscar_close(fd));
        ok(oscar_remove("/gone",0));ok(oscar_sync());ok(oscar_unmount());
        /* A new process starts with no device registered. */
        extern int ext4_device_unregister(const char*);ok(ext4_device_unregister("disk"));
        ok(oscar_mount(512,st.st_size/512,0));
        ok(oscar_open_inode((uint32_t)kept.inode,2,&fd));char data[16];
        ok(oscar_fd_read(fd,0,data,sizeof data,&n));assert(n==6 && !memcmp(data,"before",6));
        ok(oscar_fd_write(fd,6," after",6,&n,&end));assert(end==12);ok(oscar_close(fd));
        ok(oscar_read("/kept",0,data,sizeof data,&n));assert(n==12 && !memcmp(data,"before after",12));
        assert(oscar_open_inode((uint32_t)gone.inode,0,&fd)==116);
        assert(oscar_open_inode((uint32_t)dir.inode,0,&fd)==116);
        assert(oscar_open_inode(0,0,&fd)==116 && oscar_open_inode(UINT32_MAX,0,&fd)==116);
        ok(oscar_sync());ok(oscar_unmount());puts("open by inode: a named file again after a remount; others refused");return 0;
    }
    if(!strcmp(argv[2],"integrity")){if(!e){char data[16];size_t n;assert(oscar_read("/many/file-0",0,data,sizeof data,&n)==EIO);}else assert(e==EIO);assert(oscar_error()==EIO);puts("detected metadata checksum failure: EIO");return 0;}
    if(!strcmp(argv[2],"runs")){ok(e);runs_model(strtoul(argv[3],0,10));ok(oscar_unmount());fflush(stdout);return 0;}
    if(!strcmp(argv[2],"run-insert")){ok(e);run_insert_fails();ok(oscar_unmount());fflush(stdout);return 0;}
    if(!strcmp(argv[2],"run-group-end")){
        /* Free blocks behind a run that reaches its group's last block, so only the group's end can stop it. At 1 KiB blocks
         * in 64 MiB, the first group has about 3.7 MiB free: this leaves its last 700 KiB for the run. */
        ok(e);run_write("/early",16<<10,16<<10,6);run_write("/fill",3<<20,1<<20,7);ok(oscar_sync());
        ok(oscar_remove("/early",0));
        int fd;ok(oscar_open("/fill",2,&fd));static unsigned char more[2<<20];memset(more,8,sizeof more);
        size_t n;uint64_t end;ok(oscar_fd_write(fd,3<<20,more,sizeof more,&n,&end));assert(n==sizeof more);
        ok(oscar_close(fd));ok(oscar_unmount());puts("a run stops at its group's end");fflush(stdout);return 0;
    }
    if(!strcmp(argv[2],"runs-long")){
        /* More contiguous blocks than an extent can hold. */
        ok(e);run_write("/run-long",(uint64_t)(32768+4096)*4096,1<<20,5);
        run_verify("/run-long",(uint64_t)(32768+4096)*4096,5);ok(oscar_unmount());puts("runs longer than an extent: ok");fflush(stdout);return 0;
    }
    if(!strcmp(argv[2],"bitmap-corrupt")){
        /* The first use of a bitmap still checks it, and nothing goes on after that. */
        ok(e);ok(oscar_create("/after-corrupt",0100644,0,0));int fd;ok(oscar_open("/after-corrupt",2,&fd));
        static char data[1<<20];size_t n,end;e=oscar_fd_write(fd,0,data,sizeof data,&n,&end);if(!e)e=oscar_sync();
        assert(e);puts("corrupt bitmap refused");fflush(stdout);_exit(0);
    }
    if(!strcmp(argv[2],"poison")){
        /* Every kind of block that isn't filled whole, none of it holding the allocator's poison of its own. */
        ok(e);ok(oscar_create("/poison",0040755,0,0));
        static unsigned char block[4096];memset(block,7,sizeof block);size_t n;uint64_t end;char path[64];
        /* A directory with an index, and an extent tree with more than one level. Every third, as every other would make a bitmap that looks like the poison. */
        for(int i=0;i<600;i++){snprintf(path,sizeof path,"/poison/a-long-enough-name-to-fill-blocks-%d",i);ok(oscar_create(path,0100644,0,0));ok(oscar_maintain());}
        int fd;ok(oscar_create("/poison-deep",0100644,0,0));ok(oscar_open("/poison-deep",2,&fd));
        for(uint64_t k=0;k<800;k++){ok(oscar_fd_write(fd,3*k*4096,block,sizeof block,&n,&end));ok(oscar_maintain());if(k%64==0)ok(oscar_sync());}
        ok(oscar_close(fd));ok(oscar_sync());
        for(int i=0;i<600;i+=3){snprintf(path,sizeof path,"/poison/a-long-enough-name-to-fill-blocks-%d",i);ok(oscar_remove(path,0));ok(oscar_maintain());}
        ok(oscar_unmount());puts("poison workload: written");fflush(stdout);return 0;
    }
    if(!strcmp(argv[2],"reject")){assert(e);puts("unsupported image rejected");return 0;}ok(e);
    if(!strcmp(argv[2],"seed")){unsigned char b[8192];size_t n;for(int i=0;i<300;i++){char path[64];snprintf(path,sizeof path,"/many/file-%d",i);ok(oscar_read(path,0,b,sizeof b,&n));assert(n==12 && !memcmp(b,"seed fixture",12));}for(int i=0;i<20;i++){ok(oscar_read("/extents",(uint64_t)i*8192,b,4096,&n));assert(n==4096);for(size_t j=0;j<n;j++)assert(b[j]==0);}assert(oscar_create("/denied",0100644,0,0)==EROFS);ok(oscar_unmount());puts("stored metadata checksum seed: read-only ok");return 0;}
    if(!strcmp(argv[2],"readonly")){assert(oscar_create("/denied",0100644,0,0)==EROFS);ok(oscar_unmount());puts("readonly: ok");return 0;}
    /* After a stop mid-session: orphans pending and an unclean state, still readable without writing anything. */
    if(!strcmp(argv[2],"readonly-orphans")){
        struct oscar_stat st;ok(oscar_stat("/keep",&st));assert(oscar_stat("/gone",&st)==ENOENT);
        char data[4];size_t n;ok(oscar_read("/keep",0,data,4,&n));assert(n==4 && !memcmp(data,"kept",4));
        assert(oscar_create("/denied",0100644,0,0)==EROFS);ok(oscar_unmount());puts("read-only after an unclean stop with orphans: ok");return 0;}
    if(!strcmp(argv[2],"sparse")){sparse_model(strtoul(argv[3],0,10));ok(oscar_unmount());return 0;}
    /* A new filesystem's groups are initialized when first used (uninit_bg; ext4_mkfs.c init_bgs): more files than
     * one group has inodes, and files larger than a group, over a disk whose inode tables still hold stale bytes. */
    if(!strcmp(argv[2],"lazy-fill")){
        ok(e);static unsigned char b[1<<20];size_t n;uint64_t end;char name[48];
        ok(oscar_create("/many",0040755,0,0));
        for(int i=0;i<20000;i++){
            snprintf(name,sizeof name,"/many/f-%d",i);ok(oscar_create(name,0100644,0,0));
            ok(oscar_write(name,0,name,strlen(name),&n));if(i%512==0)ok(oscar_maintain());
        }
        for(int f=0;f<3;f++){
            snprintf(name,sizeof name,"/big-%d",f);int fd;ok(oscar_create(name,0100644,0,0));ok(oscar_open(name,2,&fd));
            for(int k=0;k<200;k++){memset(b,f*7+k,sizeof b);ok(oscar_fd_write(fd,(uint64_t)k<<20,b,sizeof b,&n,&end));assert(n==sizeof b);if(k%16==0)ok(oscar_maintain());}
            ok(oscar_close(fd));
        }
        ok(oscar_sync());ok(oscar_unmount());puts("lazy-fill: 20000 files and 600 MiB across groups");return 0;
    }
    /* A file far larger than the journal: removing or shrinking it takes more transactions than one request can commit in a row. */
    /* Blocks with holes between them can't share an extent, so the tree needs two levels of index. Cutting across a
     * whole leaf changes an index block, in steps of CONFIG_MAX_TRUNCATE_SIZE, the later of which read it back. */
    if(!strcmp(argv[2],"deep-write")){
        const char *const names[]={"/deep","/cut"};static unsigned char b[4096];size_t n;uint64_t end;
        for(int i=0;i<2;i++){
            int fd;ok(oscar_create(names[i],0100644,0,0));ok(oscar_open(names[i],2,&fd));
            for(uint64_t k=0;k<3000;k++){memset(b,(int)k,sizeof b);ok(oscar_fd_write(fd,2*k*4096,b,sizeof b,&n,&end));assert(n==sizeof b);if(k%64==0)ok(oscar_maintain());}
            ok(oscar_close(fd));
        }
        ok(oscar_unmount());puts("deep trees: written");return 0;
    }
    if(!strcmp(argv[2],"deep-cut")){
        int fd;ok(oscar_open("/cut",2,&fd));ok(oscar_fd_truncate(fd,2000*4096));ok(oscar_close(fd));
        ok(oscar_remove("/deep",0));assert(!oscar_error());
        ok(oscar_unmount());puts("deep trees: cut and removed");return 0;
    }
    if(!strcmp(argv[2],"deep-verify")){
        unsigned char b[4096];size_t n;int fd;ok(oscar_open("/cut",2,&fd));
        for(uint64_t k=0;k<1000;k++){ok(oscar_fd_read(fd,2*k*4096,b,sizeof b,&n));assert(n==sizeof b && b[0]==(unsigned char)k);}
        ok(oscar_close(fd));ok(oscar_remove("/cut",0));assert(!oscar_error());
        ok(oscar_unmount());puts("deep trees: what stayed reads back");return 0;
    }
    if(!strcmp(argv[2],"huge")){
        size_t n;for(int round=0;round<2;round++){
            ok(oscar_create("/huge",0100644,0,0));ok(oscar_truncate("/huge",8ULL<<30));ok(oscar_write("/huge",8ULL<<30,"tail",4,&n));
            if(round)ok(oscar_truncate("/huge",4096));
            ok(oscar_remove("/huge",0));
        }
        ok(oscar_create("/after",0100644,0,0));ok(oscar_write("/after",0,"after",5,&n));
        char data[5];ok(oscar_read("/after",0,data,5,&n));assert(n==5 && !memcmp(data,"after",5));
        ok(oscar_unmount());puts("huge: ok");return 0;
    }
    /* A committed transaction left in the journal: the session ends without a checkpoint or unmount. */
    if(!strcmp(argv[2],"journal-crash")){
        ok(e);size_t n;ok(oscar_create("/journaled",0100644,0,0));ok(oscar_write("/journaled",0,"replayed from the journal",25,&n));
        ok(oscar_sync());_exit(77);
    }
    /* A read-only mount replays it in memory: the file is there, nothing can be written, and the disk is untouched. */
    if(!strcmp(argv[2],"replay-readonly")){
        ok(e);assert(oscar_replayed_blocks()>0);
        char data[25];size_t n;ok(oscar_read("/journaled",0,data,sizeof data,&n));assert(n==25 && !memcmp(data,"replayed from the journal",25));
        assert(oscar_create("/denied",0100644,0,0)==EROFS);ok(oscar_unmount());
        printf("read-only replay: %u device blocks in memory, journaled file visible\n",oscar_replayed_blocks());return 0;
    }
    if(!strcmp(argv[2],"verify-crash")){struct oscar_stat info;assert(oscar_stat("/gone",&info)==ENOENT);ok(oscar_sync());_exit(77);}
    if(!strcmp(argv[2],"reap-crash") || !strcmp(argv[2],"reap-cut")){
        ok(oscar_create("/gone",0100600,0,0));int fd;ok(oscar_open("/gone",O_RDWR,&fd));size_t n;ok(oscar_write("/gone",0,"orphan",6,&n));ok(oscar_remove("/gone",0));if(argc>3)stop_after=strtol(argv[3],0,10);ok(oscar_close(fd));ok(oscar_sync());_exit(77);
    }
    /* A file deleted while open, synced, then a stop: the orphan is on the disk. */
    if(!strcmp(argv[2],"orphan-sync-crash")){
        size_t n;ok(oscar_create("/keep",0100644,0,0));ok(oscar_write("/keep",0,"kept",4,&n));
        ok(oscar_create("/gone",0100600,0,0));int fd;ok(oscar_open("/gone",O_RDWR,&fd));ok(oscar_write("/gone",0,"orphan",6,&n));
        ok(oscar_remove("/gone",0));ok(oscar_sync());_exit(77);
    }
    if(!strcmp(argv[2],"rename-prepare")){
        size_t n;ok(oscar_create("/source",0100644,0,0));ok(oscar_create("/target",0100644,0,0));ok(oscar_write("/source",0,"new",3,&n));ok(oscar_write("/target",0,"old",3,&n));ok(oscar_sync());ok(oscar_unmount());return 0;
    }
    if(!strcmp(argv[2],"rename-cut")){
        int fd;ok(oscar_open("/target",O_RDWR,&fd));stop_after=strtol(argv[3],0,10);ok(oscar_rename("/source","/target",0));_exit(77);
    }
    if(!strcmp(argv[2],"rename-verify")){
        char data[3];size_t n;ok(oscar_read("/target",0,data,3,&n));assert(n==3);
        if(!memcmp(data,"old",3)){ok(oscar_read("/source",0,data,3,&n));assert(n==3 && !memcmp(data,"new",3));}
        else {assert(!memcmp(data,"new",3));struct oscar_stat st;assert(oscar_stat("/source",&st)==ENOENT);}
        ok(oscar_unmount());puts("replacement crash atomicity: ok");return 0;
    }
    if(!strcmp(argv[2],"posix") || !strcmp(argv[2],"orphancrash")){
        ok(oscar_create("/parent",0040700,0,0));ok(oscar_create("/parent/child",0100600,0,0));
        ok(oscar_create("/old",0100644,0,0));size_t n;ok(oscar_write("/old",0,"old",3,&n));int fd;ok(oscar_open("/old",O_RDWR,&fd));
        ok(oscar_link("/old","/alias"));struct oscar_info info;ok(oscar_fd_info(fd,&info));assert(info.links==2);
        uint64_t atime=1700000000123456789ULL,mtime=1700000000987654321ULL;ok(oscar_fd_times(fd,3,atime,mtime));ok(oscar_fd_info(fd,&info));assert(info.atime==atime && info.mtime==mtime);
        ok(oscar_remove("/old",0));ok(oscar_remove("/alias",0));ok(oscar_fd_info(fd,&info));assert(info.links==0);
        uint64_t end;ok(oscar_fd_write(fd,0,"kept",4,&n,&end));char data[8];ok(oscar_fd_read(fd,0,data,sizeof data,&n));assert(n==4 && !memcmp(data,"kept",4));
        if(!strcmp(argv[2],"orphancrash"))_exit(77);
        ok(oscar_create("/old",0100644,0,0));int fresh;ok(oscar_open("/old",O_RDWR,&fresh));struct oscar_info other;ok(oscar_fd_info(fresh,&other));assert(other.inode!=info.inode);ok(oscar_close(fresh));ok(oscar_close(fd));
        ok(oscar_create("/source",0100644,0,0));ok(oscar_write("/source",0,"new",3,&n));ok(oscar_write("/old",0,"target",6,&n));ok(oscar_open("/old",O_RDWR,&fd));ok(oscar_rename("/source","/old",0));ok(oscar_fd_read(fd,0,data,sizeof data,&n));assert(n==6 && !memcmp(data,"target",6));ok(oscar_close(fd));ok(oscar_read("/old",0,data,sizeof data,&n));assert(n==3 && !memcmp(data,"new",3));
        ok(oscar_sync());ok(oscar_unmount());puts("POSIX inode lifetime: ok");return 0;
    }
    if(!strcmp(argv[2],"flight") || !strcmp(argv[2],"flight-cut")){
        /* Requests served while a commit waits for its flush: new files, writes over what it is writing, renames and
         * removals. Each must read back at once, and every cut must leave a disk that replays clean. */
        if(argc>3)stop_after=strtol(argv[3],0,10);
        ok(e);unsigned char data[40000],back[40000];size_t n;int flights=0,checkpoints=0;
        for(unsigned round=0;round<12;round++){
            char a[32],b[32],c[32];snprintf(a,sizeof a,"/a%u",round);snprintf(b,sizeof b,"/b%u",round);snprintf(c,sizeof c,"/c%u",round);
            for(size_t i=0;i<sizeof data;i++)data[i]=(unsigned char)(i*7+round);
            ok(oscar_create(a,0100644,0,0));ok(oscar_write(a,0,data,sizeof data,&n));assert(n==sizeof data);
            ok(oscar_sync_begin());flights+=oscar_flight();
            /* Meanwhile: another file, then over the one being committed, then names. */
            ok(oscar_create(b,0100644,0,0));ok(oscar_write(b,0,data,sizeof data/2,&n));
            if(round%2){for(size_t i=0;i<4096;i++)data[i]^=0x5a;ok(oscar_write(a,0,data,4096,&n));}
            ok(oscar_read(a,0,back,sizeof back,&n));assert(n==sizeof data && !memcmp(back,data,sizeof data));
            ok(oscar_rename(b,c,0));
            if(round%3==1){
                /* A checkpoint in flight, and a new file meanwhile. */
                char d[32];snprintf(d,sizeof d,"/d%u",round);
                ok(oscar_checkpoint_begin());checkpoints+=oscar_flight();
                ok(oscar_create(d,0100644,0,0));ok(oscar_write(d,0,data,4096,&n));
            }
            if(round%3==0){ok(oscar_create("/gone",0100644,0,0));ok(oscar_remove("/gone",0));}
            if(round%4==3)ok(oscar_remove(a,0));
            if(round%2)ok(oscar_land());
        }
        ok(oscar_sync());
        printf("flight: %d of 12 commits and %d of 4 checkpoints flew\n",flights,checkpoints);assert(flights>0 && checkpoints>0);
        for(unsigned round=0;round<12;round++){
            char a[32],c[32];snprintf(a,sizeof a,"/a%u",round);snprintf(c,sizeof c,"/c%u",round);struct oscar_stat st;
            assert(oscar_stat(a,&st)==(round%4==3?ENOENT:0));ok(oscar_stat(c,&st));assert(st.size==sizeof data/2);
        }
        if(stop_after>=0)_exit(78);
    }else if(!strcmp(argv[2],"reuse")){
        /* A file replaced again and again without a sync, as a program saving its settings does. The new copy's data
         * goes elsewhere than the blocks the old one freed: data written there would wait for a commit first. */
        unsigned char data[16384],back[16384];size_t n;
        ok(oscar_sync());long before=flushes;
        for(unsigned i=0;i<16;i++){
            memset(data,(int)i,sizeof data);
            ok(oscar_create("/new",0100644,0,0));ok(oscar_write("/new",0,data,sizeof data,&n));assert(n==sizeof data);
            ok(oscar_rename("/new","/settings",0));ok(oscar_maintain());
        }
        long during=flushes-before;
        ok(oscar_sync());ok(oscar_read("/settings",0,back,sizeof back,&n));assert(n==sizeof back && !memcmp(back,data,sizeof data));
        /* With a smaller queue, it fills and commits now and then; a commit forced by each replacement would be 16. */
        printf("reuse: %ld flushes in 16 replacements\n",during);assert(fsd_queue_bytes()>=32u<<20?during==0:during<=4);
    }else if(!strcmp(argv[2],"flight-verify")){
        unsigned char data[40000],back[40000];size_t n;
        for(unsigned round=0;round<12;round++){
            char a[32],c[32];snprintf(a,sizeof a,"/a%u",round);snprintf(c,sizeof c,"/c%u",round);struct oscar_stat st;
            for(size_t i=0;i<sizeof data;i++)data[i]=(unsigned char)(i*7+round);
            if(round%2)for(size_t i=0;i<4096;i++)data[i]^=0x5a;
            if(round%4==3)assert(oscar_stat(a,&st)==ENOENT);
            else{ok(oscar_read(a,0,back,sizeof back,&n));assert(n==sizeof data && !memcmp(back,data,sizeof data));}
            ok(oscar_read(c,0,back,sizeof back,&n));assert(n==sizeof data/2);
            char d[32];snprintf(d,sizeof d,"/d%u",round);assert(oscar_stat(d,&st)==(round%3==1?0:ENOENT));
        }
        puts("flight: everything read back after remount");
    }else if(!strcmp(argv[2],"write") || !strcmp(argv[2],"crash")){
        if(argc>3)stop_after=strtol(argv[3],0,10);
        ok(oscar_create("/persistent",0100644,0,0));
        unsigned char data[60000];for(size_t i=0;i<sizeof data;i++)data[i]=(i*13+7)%251;
        for(unsigned i=0;i<20;i++){size_t n;ok(oscar_write("/persistent",i*sizeof data,data,sizeof data,&n));assert(n==sizeof data);}
        ok(oscar_sync());ok(oscar_rename("/persistent","/renamed",0));
        ok(oscar_create("/removed",0100644,0,0));ok(oscar_remove("/removed",0));
    }else if(!strcmp(argv[2],"verify")){
        unsigned char data[60000];for(unsigned i=0;i<20;i++){size_t n;ok(oscar_read("/renamed",i*sizeof data,data,sizeof data,&n));assert(n==sizeof data);for(size_t j=0;j<n;j++)assert(data[j]==(j*13+7)%251);}
        ok(oscar_truncate("/renamed",17));size_t n;ok(oscar_read("/renamed",0,data,sizeof data,&n));assert(n==17);
    }else if(!strcmp(argv[2],"large")){
        struct oscar_stat info;ok(oscar_stat("/large",&info));assert(info.size==5368709243ULL);
        unsigned char b[123];size_t n;ok(oscar_read("/large",5368709120ULL,b,sizeof b,&n));assert(n==sizeof b);
        for(size_t i=0;i<n;i++)assert(b[i]==0);
    }else if(!strcmp(argv[2],"flusherror")){
        ok(oscar_create("/error",0100644,0,0));flush_failed=1;size_t n;ok(oscar_write("/error",0,"x",1,&n));assert(oscar_sync()==EIO);assert(oscar_create("/later",0100644,0,0)==EIO);puts("flush error: propagated");return 0;
    }else if(!strcmp(argv[2],"ioerror")){
        ok(oscar_create("/error",0100644,0,0));failed=1;size_t n;ok(oscar_write("/error",0,"x",1,&n));assert(oscar_sync()==EIO);assert(oscar_write("/error",0,"x",1,&n)==EIO);puts("I/O error: propagated");return 0;
    }else if(!strcmp(argv[2],"remount")){
        /* The disk leaves with writes unfinished and returns: synced files stay, old descriptors die, writing works. */
        extern int oscar_remount(uint32_t,uint64_t,int);
        struct oscar_info info;size_t n;char data[6];int fd;
        ok(oscar_create("/kept",0100644,0,0));ok(oscar_write("/kept",0,"kept\n",5,&n));ok(oscar_sync());
        ok(oscar_open("/kept",0,&fd));
        for(int round=0;round<3;round++){
            char path[32];snprintf(path,sizeof path,"/unsynced-%d",round);
            ok(oscar_create(path,0100644,0,0));
            failed=1;assert(oscar_write(path,0,"x",1,&n)||oscar_sync());assert(oscar_error());
            failed=0;ok(oscar_remount(512,st.st_size/512,0));assert(!oscar_error());
            assert(oscar_fd_info(fd,&info)==EBADF);
            ok(oscar_read("/kept",0,data,5,&n));assert(n==5 && !memcmp(data,"kept\n",5));
            snprintf(path,sizeof path,"/after-%d",round);
            ok(oscar_create(path,0100644,0,0));ok(oscar_write(path,0,"new",3,&n));ok(oscar_sync());
            ok(oscar_open("/kept",0,&fd));
        }
        puts("remount: ok");
    }else if(!strcmp(argv[2],"recover")){ok(oscar_sync());
    }else if(!strcmp(argv[2],"recover-write")){
        /* Replay may have rewritten a bitmap: allocating after it must find the bitmap good. */
        ok(oscar_create("/after-replay",0100644,0,0));int fd;ok(oscar_open("/after-replay",2,&fd));
        static char data[1<<20];size_t n,end;ok(oscar_fd_write(fd,0,data,sizeof data,&n,&end));assert(n==sizeof data);
        ok(oscar_close(fd));ok(oscar_sync());}
    ok(oscar_unmount());close(disk);puts("adapter: ok");return 0;
}
