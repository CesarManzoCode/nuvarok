// Aparato Intel falso para correr el compilador de sombreadores de Mesa sin gráfica Intel:
// contesta las consultas del controlador y nunca ejecuta nada. Se carga con LD_PRELOAD.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <unistd.h>
#include <drm/drm.h>
#include <drm/i915_drm.h>
#include <drm/xe_drm.h>
#include <xf86drm.h>
#define RUTA "/dev/dri/renderD250"
static int fdf[64], nf; static int objs[4096]; static uint64_t tam[4096]; static int nobj=1; static int sig=1;
static uint32_t id(void){return strtoul(getenv("FALSO_ID"),0,16);}
static int es_xe(void){return getenv("FALSO_XE")&&*getenv("FALSO_XE")=='1';}
static int ver(void){return atoi(getenv("FALSO_VER"));}        // 900,1100,1200,1255,2004,3000
static int discreta(void){return getenv("FALSO_VRAM")!=0;}
static int mio(int fd){for(int i=0;i<nf;i++) if(fdf[i]==fd) return 1; return 0;}
// Mesa duplica el descriptor: la copia es el mismo aparato.
static int copia(int fd,int r){if(r>=0&&mio(fd)&&nf<64) fdf[nf++]=r; return r;}
int fcntl64(int fd,int op,...){va_list a;va_start(a,op);void*x=va_arg(a,void*);va_end(a); static int(*r)(int,int,...); if(!r) r=dlsym(RTLD_NEXT,"fcntl64"); int v=r(fd,op,x); return op==F_DUPFD||op==F_DUPFD_CLOEXEC?copia(fd,v):v;}
int fcntl(int fd,int op,...){va_list a;va_start(a,op);void*x=va_arg(a,void*);va_end(a); return fcntl64(fd,op,x);}
int dup(int fd){static int(*r)(int); if(!r) r=dlsym(RTLD_NEXT,"dup"); return copia(fd,r(fd));}
static int nuevo(void){int f=memfd_create("falso",0); fdf[nf++]=f; return f;}
static void pon_stat(struct stat*s){memset(s,0,sizeof*s); s->st_mode=S_IFCHR|0666; s->st_rdev=makedev(226,250);}
int open64(const char*p,int f,...){va_list a;va_start(a,f);mode_t m=va_arg(a,int);va_end(a);
 if(p&&!strcmp(p,RUTA)) return nuevo(); static int(*r)(const char*,int,...); if(!r) r=dlsym(RTLD_NEXT,"open64"); return r(p,f,m);}
int open(const char*p,int f,...){va_list a;va_start(a,f);mode_t m=va_arg(a,int);va_end(a); return open64(p,f,m);}
int stat64(const char*p,struct stat64*s){ if(p&&!strcmp(p,RUTA)){pon_stat((void*)s);return 0;} static int(*r)(const char*,struct stat64*); if(!r) r=dlsym(RTLD_NEXT,"stat64"); return r(p,s);}
int stat(const char*p,struct stat*s){return stat64(p,(void*)s);}
int fstat64(int fd,struct stat64*s){ if(mio(fd)){pon_stat((void*)s);return 0;} static int(*r)(int,struct stat64*); if(!r) r=dlsym(RTLD_NEXT,"fstat64"); return r(fd,s);}
int fstat(int fd,struct stat*s){return fstat64(fd,(void*)s);}
int access(const char*p,int m){ if(p&&!strcmp(p,RUTA)) return 0; static int(*r)(const char*,int); if(!r) r=dlsym(RTLD_NEXT,"access"); return r(p,m);}
static drmDevice dv; static drmPciBusInfo bi={0,3,0,0}; static drmPciDeviceInfo di; static char*nd[DRM_NODE_MAX]; static char *ncomp[]={0};
static void arma(void){di.vendor_id=0x8086;di.device_id=id();di.subvendor_id=0x8086;di.subdevice_id=1;di.revision_id=getenv("FALSO_REV")?atoi(getenv("FALSO_REV")):8;
 nd[DRM_NODE_RENDER]=RUTA; nd[DRM_NODE_PRIMARY]=RUTA; dv.nodes=nd; dv.available_nodes=1<<DRM_NODE_RENDER|1<<DRM_NODE_PRIMARY; dv.bustype=DRM_BUS_PCI; dv.businfo.pci=&bi; dv.deviceinfo.pci=&di;(void)ncomp;}
int drmGetDevices2(uint32_t f,drmDevicePtr*d,int n){arma(); if(d&&n>0) d[0]=&dv; return 1;}
int drmGetDevice2(int fd,uint32_t f,drmDevicePtr*d){arma(); *d=&dv; return 0;}
void drmFreeDevices(drmDevicePtr*d,int n){} void drmFreeDevice(drmDevicePtr*d){}
void*mmap64(void*a,size_t l,int p,int fl,int fd,off_t o){ static void*(*r)(void*,size_t,int,int,int,off_t); if(!r) r=dlsym(RTLD_NEXT,"mmap64");
 if(mio(fd)){int h=o>>32; if(h>0&&h<nobj) return r(a,l,p,(fl&MAP_FIXED)|MAP_SHARED,objs[h],o&0xffffffff);} return r(a,l,p,fl,fd,o);}
static int crea(uint64_t t){int f=memfd_create("bo",0); if(ftruncate(f,t+65536)) ; objs[nobj]=f; tam[nobj]=t; return nobj++;}
static int da(struct drm_xe_device_query*q,const void*b,uint32_t n){ if(!q->size){q->size=n;return 0;} memcpy((void*)q->data,b,n<q->size?n:q->size); return 0;}
static struct{uint64_t va,o,n;uint32_t h;}mapa[4096]; static int nm;
static int xe(unsigned nr,void*arg){
 switch(nr){
 case DRM_XE_DEVICE_QUERY:{struct drm_xe_device_query*q=arg; static uint64_t B[512]; memset(B,0,sizeof B);
  switch(q->query){
  case DRM_XE_DEVICE_QUERY_ENGINES:{struct drm_xe_query_engines*e=(void*)B; int c[]={0,1,4}; e->num_engines=3; for(int i=0;i<3;i++){e->engines[i].instance.engine_class=c[i];} return da(q,B,sizeof*e+3*sizeof e->engines[0]);}
  case DRM_XE_DEVICE_QUERY_MEM_REGIONS:{struct drm_xe_query_mem_regions*m=(void*)B; m->num_mem_regions=1+discreta(); m->mem_regions[0].min_page_size=4096; m->mem_regions[0].total_size=16ull<<30;
   if(discreta()){m->mem_regions[1].mem_class=1;m->mem_regions[1].instance=1;m->mem_regions[1].min_page_size=65536;m->mem_regions[1].total_size=m->mem_regions[1].cpu_visible_size=8ull<<30;} return da(q,B,sizeof*m+m->num_mem_regions*sizeof m->mem_regions[0]);}
  case DRM_XE_DEVICE_QUERY_CONFIG:{struct drm_xe_query_config*c=(void*)B; c->num_params=5; c->info[0]=id()|((uint64_t)(getenv("FALSO_REV")?atoi(getenv("FALSO_REV")):8)<<16); c->info[1]=discreta()|2; c->info[2]=discreta()?65536:4096; c->info[3]=48; c->info[4]=2; return da(q,B,sizeof*c+40);}
  case DRM_XE_DEVICE_QUERY_GT_LIST:{struct drm_xe_query_gt_list*g=(void*)B; g->num_gt=1; g->gt_list[0].reference_clock=19200000; g->gt_list[0].near_mem_regions=discreta()?2:1; g->gt_list[0].far_mem_regions=discreta()?1:0; g->gt_list[0].ip_ver_major=ver()/100; g->gt_list[0].ip_ver_minor=ver()%100; g->gt_list[0].ip_ver_rev=4; return da(q,B,sizeof*g+sizeof g->gt_list[0]);}
  case DRM_XE_DEVICE_QUERY_HWCONFIG:{ if(!q->size){q->size=0;return 0;} return 0;}
  case DRM_XE_DEVICE_QUERY_GT_TOPOLOGY:{ uint8_t*p=(void*)B; int n=0; int t[]={DRM_XE_TOPO_DSS_GEOMETRY,DRM_XE_TOPO_DSS_COMPUTE,DRM_XE_TOPO_L3_BANK,ver()>=2000?DRM_XE_TOPO_SIMD16_EU_PER_DSS:DRM_XE_TOPO_EU_PER_DSS};
    for(int i=0;i<4;i++){struct drm_xe_query_topology_mask*m=(void*)(p+n); m->gt_id=0;m->type=t[i];m->num_bytes=i==3?4:8; memset(m->mask,0,8); if(i<2) m->mask[0]=0x0f; else if(i==2) m->mask[0]=0xff; else {m->mask[0]=0xff; if(ver()<2000) m->mask[1]=0xff;} n+=sizeof*m+m->num_bytes;} return da(q,B,n);}
  case DRM_XE_DEVICE_QUERY_UC_FW_VERSION:{struct drm_xe_query_uc_fw_version*u=(void*)B; u->major_ver=1;u->minor_ver=20;return da(q,B,sizeof*u);}
  case DRM_XE_DEVICE_QUERY_ENGINE_CYCLES:{ if(!q->size){q->size=sizeof(struct drm_xe_query_engine_cycles);return 0;} struct drm_xe_query_engine_cycles*c=(void*)q->data;c->width=36;c->engine_cycles=1;c->cpu_timestamp=1;return 0;}
  } errno=ENODEV; return -1;}
 case DRM_XE_GEM_CREATE:{struct drm_xe_gem_create*g=arg; g->handle=crea(g->size); return 0;}
 case DRM_XE_GEM_MMAP_OFFSET:{struct drm_xe_gem_mmap_offset*g=arg; g->offset=(uint64_t)g->handle<<32; return 0;}
 case DRM_XE_VM_CREATE:((struct drm_xe_vm_create*)arg)->vm_id=1; return 0;
 case DRM_XE_VM_BIND:{struct drm_xe_vm_bind*b=arg; struct drm_xe_vm_bind_op*o=b->num_binds==1?&b->bind:(void*)b->vector_of_binds; for(unsigned i=0;i<b->num_binds;i++) if(o[i].op==DRM_XE_VM_BIND_OP_MAP&&o[i].obj&&nm<4096){mapa[nm].va=o[i].addr;mapa[nm].h=o[i].obj;mapa[nm].o=o[i].obj_offset;mapa[nm].n=o[i].range;nm++;} return 0;}
 case DRM_XE_EXEC:{ // vuelca el espacio de instrucciones
   char*d=getenv("FALSO_VUELCO"); if(!d) return 0; for(int i=0;i<nm;i++){ if(mapa[i].va>>32!=2||(mapa[i].va&0xffffffff)>=0xc0000000) continue; uint64_t n=mapa[i].n; if(mapa[i].va-0x200000000>1<<20) continue; char*p=malloc(n); ssize_t l=pread(objs[mapa[i].h],p,n,mapa[i].o); FILE*f=fopen(d,"r+b"); if(!f) f=fopen(d,"wb"); fseek(f,mapa[i].va-0x200000000,0); if(l>0) fwrite(p,1,l,f); fclose(f); free(p);} return 0;}
 case DRM_XE_EXEC_QUEUE_CREATE:((struct drm_xe_exec_queue_create*)arg)->exec_queue_id=sig++; return 0;
 case DRM_XE_EXEC_QUEUE_GET_PROPERTY:((struct drm_xe_exec_queue_get_property*)arg)->value=0; return 0;
 } return 0;}
// Con `FALSO_BOS`, deja el contenido de cada memoria de cada lote, con su dirección.
static void vuelca(struct drm_i915_gem_exec_object2*o,unsigned n){ static int lote; const char*d=getenv("FALSO_BOS"); if(!d) return; lote++;
 for(unsigned i=0;i<n;i++){ unsigned h=o[i].handle; if(h>=4096||!tam[h]) continue; char*p=malloc(tam[h]); ssize_t l=pread(objs[h],p,tam[h],0); char r[512]; snprintf(r,sizeof r,"%s/%d-%llx.bo",d,lote,(unsigned long long)h<<22); FILE*f=fopen(r,"wb"); if(f){if(l>0) fwrite(p,1,l,f); fclose(f);} free(p);} }
static int i9(unsigned nr,void*arg){
 switch(nr){
 case DRM_I915_GETPARAM:{struct drm_i915_getparam*g=arg; int v=1; switch(g->param){
   case I915_PARAM_CHIPSET_ID: v=id(); break; case I915_PARAM_REVISION: v=getenv("FALSO_REV")?atoi(getenv("FALSO_REV")):8; break;
   case I915_PARAM_CS_TIMESTAMP_FREQUENCY: v=12000000; break; case I915_PARAM_SLICE_MASK: v=1; break; case I915_PARAM_SUBSLICE_MASK: v=7; break;
   case I915_PARAM_SUBSLICE_TOTAL: v=3; break; case I915_PARAM_EU_TOTAL: v=24; break; case I915_PARAM_MMAP_GTT_VERSION: v=4; break; case I915_PARAM_HAS_SEMAPHORES: v=1;break;
   case I915_PARAM_HAS_ALIASING_PPGTT: v=3; break; case I915_PARAM_CMD_PARSER_VERSION: v=10; break; case I915_PARAM_HAS_SCHEDULER: v=7; break; case I915_PARAM_NUM_FENCES_AVAIL: v=32; break;
   case I915_PARAM_HAS_EXEC_TIMELINE_FENCES: v=1; break; case I915_PARAM_OA_TIMESTAMP_FREQUENCY: v=12000000; break; case I915_PARAM_PXP_STATUS: errno=ENODEV; return -1; }
   *g->value=v; return 0;}
 case DRM_I915_QUERY:{struct drm_i915_query*q=arg; struct drm_i915_query_item*it=(void*)q->items_ptr; for(unsigned i=0;i<q->num_items;i++){ static uint64_t B[256]; memset(B,0,sizeof B); int n=-ENODEV;
   if(it[i].query_id==DRM_I915_QUERY_TOPOLOGY_INFO||it[i].query_id==DRM_I915_QUERY_GEOMETRY_SUBSLICES){struct drm_i915_query_topology_info*t=(void*)B; int ss=ver()>=1200?6:ver()>=1100?8:3, eu=ver()>=1200?16:8; t->max_slices=1;t->max_subslices=ss;t->max_eus_per_subslice=eu;t->subslice_offset=1;t->subslice_stride=1;t->eu_offset=2;t->eu_stride=eu/8; t->data[0]=1;t->data[1]=(1<<ss)-1; memset(t->data+2,0xff,ss*eu/8); n=sizeof*t+2+ss*eu/8;}
   else if(it[i].query_id==DRM_I915_QUERY_ENGINE_INFO){struct drm_i915_query_engine_info*e=(void*)B; e->num_engines=2; e->engines[0].engine.engine_class=0; e->engines[1].engine.engine_class=1; n=sizeof*e+2*sizeof e->engines[0];}
   else if(it[i].query_id==DRM_I915_QUERY_MEMORY_REGIONS){struct drm_i915_query_memory_regions*r=(void*)B; r->num_regions=1; r->regions[0].probed_size=16ull<<30; r->regions[0].unallocated_size=16ull<<30; n=sizeof*r+sizeof r->regions[0];}
   if(n>0&&it[i].length){memcpy((void*)it[i].data_ptr,B,n<it[i].length?n:it[i].length);} it[i].length=n;} return 0;}
 case DRM_I915_GEM_CREATE:{struct drm_i915_gem_create*g=arg; g->handle=crea(g->size); return 0;}
 case DRM_I915_GEM_CREATE_EXT:{struct drm_i915_gem_create_ext*g=arg; g->handle=crea(g->size); return 0;}
 case DRM_I915_GEM_USERPTR:{struct drm_i915_gem_userptr*g=arg; g->handle=crea(g->user_size); return 0;}
 case DRM_I915_GEM_MMAP_GTT:{struct drm_i915_gem_mmap_offset*g=arg; g->offset=(uint64_t)g->handle<<32; return 0;}
 case DRM_I915_GEM_CONTEXT_CREATE:((struct drm_i915_gem_context_create*)arg)->ctx_id=sig++; return 0;
 case DRM_I915_GEM_CONTEXT_GETPARAM:{struct drm_i915_gem_context_param*p=arg; if(p->param==I915_CONTEXT_PARAM_GTT_SIZE) p->value=1ull<<48; else p->value=0; return 0;}
 case DRM_I915_GEM_VM_CREATE:((struct drm_i915_gem_vm_control*)arg)->vm_id=sig++; return 0;
 case DRM_I915_GEM_GET_APERTURE:{struct drm_i915_gem_get_aperture*a=arg; a->aper_size=a->aper_available_size=1ull<<48; return 0;}
 // Cada memoria recibe una dirección propia y se la devuelve a Mesa: así su
 // decodificador encuentra el estado desde el segundo lote.
 case DRM_I915_GEM_EXECBUFFER2:{struct drm_i915_gem_execbuffer2*e=arg; struct drm_i915_gem_exec_object2*o=(void*)(uintptr_t)e->buffers_ptr; for(unsigned i=0;i<e->buffer_count;i++) o[i].offset=(uint64_t)o[i].handle<<22; vuelca(o,e->buffer_count); return 0;}
 case DRM_I915_REG_READ:((struct drm_i915_reg_read*)arg)->val=1; return 0;
 } return 0;}
int ioctl(int fd,unsigned long rq,...){va_list a;va_start(a,rq);void*arg=va_arg(a,void*);va_end(a);
 static int(*r)(int,unsigned long,...); if(!r) r=dlsym(RTLD_NEXT,"ioctl"); if(!mio(fd)) return r(fd,rq,arg);
 unsigned nr=_IOC_NR(rq); if(getenv("FALSO_VER_IOCTL")) fprintf(stderr,"ioctl %x\n",nr);
 if(nr>=DRM_COMMAND_BASE&&nr<DRM_COMMAND_END) return es_xe()?xe(nr-DRM_COMMAND_BASE,arg):i9(nr-DRM_COMMAND_BASE,arg);
 switch(nr){
 case 0x00:{struct drm_version*v=arg; const char*n=es_xe()?"xe":"i915"; v->version_major=1;v->version_minor=6;v->version_patchlevel=0; if(v->name&&v->name_len>=strlen(n)) memcpy(v->name,n,strlen(n)); v->name_len=strlen(n); if(v->date_len&&v->date) memcpy(v->date,"0",1); v->date_len=1; if(v->desc_len&&v->desc) memcpy(v->desc,"0",1); v->desc_len=1; return 0;}
 case 0x0c:{struct drm_get_cap*c=arg; c->value=(c->capability==DRM_CAP_SYNCOBJ||c->capability==DRM_CAP_SYNCOBJ_TIMELINE)?1:0; return 0;}
 case 0xBF: ((struct drm_syncobj_create*)arg)->handle=sig++; return 0;
 case 0xCB:{struct drm_syncobj_timeline_array*t=arg; for(unsigned i=0;i<t->count_handles;i++) ((uint64_t*)t->points)[i]=0; return 0;}
 case 0x2d:{struct drm_prime_handle*p=arg; p->fd=dup(objs[p->handle]); return 0;}
 } return 0;}
