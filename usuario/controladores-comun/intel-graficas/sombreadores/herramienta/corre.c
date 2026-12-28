// Compila un sombreador con ANV y manda un despacho al aparato falso, para ver la orden
// que arma Mesa y el binario del sombreador.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <dlfcn.h>
#include <unistd.h>
#define VK_NO_PROTOTYPES
#include "vulkan/vk10.h"
typedef struct {VkStructureType sType; const void*pNext; VkBuffer buffer;} BDA;
typedef struct {VkStructureType sType; void*pNext; uint32_t flags; uint32_t mask;} AFI;
typedef struct {VkStructureType sType; void*pNext; VkBool32 f[47];} F12;
typedef struct {VkStructureType sType; void*pNext; VkBool32 f[15];} F13;
typedef struct {VkStructureType sType; void*pNext; uint32_t req;} RSS;
#define P(n) PFN_##n n
#define C(x) do{int r_=(x); if(r_){printf("falla %s = %d\n",#x,r_);exit(1);}}while(0)
int main(int c,char**v){
 void*h=dlopen("libvulkan_intel.so",RTLD_NOW); if(!h){puts(dlerror());return 1;}
 PFN_vkGetInstanceProcAddr gi=dlsym(h,"vk_icdGetInstanceProcAddr"); int (*neg)(uint32_t*)=dlsym(h,"vk_icdNegotiateLoaderICDInterfaceVersion"); uint32_t nv=5; neg(&nv);
 VkInstance in; VkApplicationInfo ai={VK_STRUCTURE_TYPE_APPLICATION_INFO,.apiVersion=VK_MAKE_VERSION(1,3,0)}; VkInstanceCreateInfo ic={VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,.pApplicationInfo=&ai};
 C(((PFN_vkCreateInstance)gi(0,"vkCreateInstance"))(&ic,0,&in));
#define I(n) PFN_##n n=(void*)gi(in,#n)
 I(vkEnumeratePhysicalDevices);I(vkGetPhysicalDeviceProperties);I(vkCreateDevice);I(vkGetDeviceProcAddr);I(vkGetPhysicalDeviceMemoryProperties);I(vkGetPhysicalDeviceQueueFamilyProperties);
 uint32_t n=1; VkPhysicalDevice pd; int r=vkEnumeratePhysicalDevices(in,&n,&pd); if(r||!n){printf("sin aparato %d\n",r);return 1;}
 VkPhysicalDeviceProperties pp; vkGetPhysicalDeviceProperties(pd,&pp); fprintf(stderr,"%s api %x\n",pp.deviceName,pp.apiVersion);
 uint32_t nq=8; VkQueueFamilyProperties qf[8]; vkGetPhysicalDeviceQueueFamilyProperties(pd,&nq,qf); int q=0; for(uint32_t i=0;i<nq;i++){fprintf(stderr,"cola %d %x\n",i,qf[i].queueFlags); if(getenv("COMPUTO")&&!(qf[i].queueFlags&1)&&(qf[i].queueFlags&2)) q=i;}
 float pr=1; VkDeviceQueueCreateInfo qc={VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,.queueFamilyIndex=q,.queueCount=1,.pQueuePriorities=&pr};
 F13 f13={53}; f13.f[8]=1/*subgroupSizeControl*/; f13.f[9]=1; F12 f12={51,&f13}; f12.f[37]=1; /*se busca abajo*/ 
 typedef struct{VkStructureType s;void*p;VkPhysicalDeviceFeatures f;}F2; F2 f2={1000059000,&f12};
 { void(*gf)(VkPhysicalDevice,F2*)=(void*)gi(in,"vkGetPhysicalDeviceFeatures2"); gf(pd,&f2); }
 VkDeviceCreateInfo dc={VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,&f2,.queueCreateInfoCount=1,.pQueueCreateInfos=&qc}; VkDevice d; C(vkCreateDevice(pd,&dc,0,&d));
#define G(n) PFN_##n n=(void*)vkGetDeviceProcAddr(d,#n)
 G(vkGetDeviceQueue);G(vkCreateShaderModule);G(vkCreatePipelineLayout);G(vkCreateComputePipelines);G(vkCreateBuffer);G(vkGetBufferMemoryRequirements);G(vkAllocateMemory);G(vkBindBufferMemory);G(vkCreateCommandPool);G(vkAllocateCommandBuffers);G(vkBeginCommandBuffer);G(vkCmdBindPipeline);G(vkCmdPushConstants);G(vkCmdDispatch);G(vkEndCommandBuffer);G(vkQueueSubmit);
 uint64_t (*bda)(VkDevice,BDA*)=(void*)vkGetDeviceProcAddr(d,"vkGetBufferDeviceAddress");
 static uint32_t sp[1<<20]; FILE*f=fopen(v[1],"rb"); size_t l=fread(sp,1,sizeof sp,f);
 VkShaderModuleCreateInfo sm={VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,.codeSize=l,.pCode=sp}; VkShaderModule m; C(vkCreateShaderModule(d,&sm,0,&m));
 VkPushConstantRange pc={VK_SHADER_STAGE_COMPUTE_BIT,0,atoi(v[2])}; VkPipelineLayoutCreateInfo pl={VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,.pushConstantRangeCount=1,.pPushConstantRanges=&pc}; VkPipelineLayout L; C(vkCreatePipelineLayout(d,&pl,0,&L));
 RSS rs={1000225001,0,atoi(v[3])};
 VkComputePipelineCreateInfo cp={VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,.stage={VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,rs.req?&rs:0,.stage=VK_SHADER_STAGE_COMPUTE_BIT,.module=m,.pName="main"},.layout=L}; VkPipeline pi; C(vkCreateComputePipelines(d,0,1,&cp,0,&pi));
 VkBufferCreateInfo bc={VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,.size=65536,.usage=0x20000|0x20}; VkBuffer b; C(vkCreateBuffer(d,&bc,0,&b)); VkMemoryRequirements mr; vkGetBufferMemoryRequirements(d,b,&mr);
 AFI af={1000060000,0,2}; VkMemoryAllocateInfo ma={VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,&af,mr.size,0}; for(int i=0;i<32;i++) if(mr.memoryTypeBits>>i&1){ma.memoryTypeIndex=i;break;} VkDeviceMemory me; C(vkAllocateMemory(d,&ma,0,&me)); C(vkBindBufferMemory(d,b,me,0));
 BDA ba={1000244001,0,b}; uint32_t push[32]; for(int i=0;i<32;i++) push[i]=0xcafe0000+i; *(uint64_t*)push=bda(d,&ba);
 VkCommandPool cpo; VkCommandPoolCreateInfo cpi={VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,.queueFamilyIndex=q}; C(vkCreateCommandPool(d,&cpi,0,&cpo)); VkCommandBufferAllocateInfo ca={VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,.commandPool=cpo,.commandBufferCount=1}; VkCommandBuffer cb; C(vkAllocateCommandBuffers(d,&ca,&cb));
 VkCommandBufferBeginInfo bi={VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO}; vkBeginCommandBuffer(cb,&bi); vkCmdBindPipeline(cb,VK_PIPELINE_BIND_POINT_COMPUTE,pi); vkCmdPushConstants(cb,L,VK_SHADER_STAGE_COMPUTE_BIT,0,pc.size,push); vkCmdDispatch(cb,5,3,1); C(vkEndCommandBuffer(cb));
 VkQueue Q; vkGetDeviceQueue(d,q,0,&Q); VkSubmitInfo si={VK_STRUCTURE_TYPE_SUBMIT_INFO,.commandBufferCount=1,.pCommandBuffers=&cb}; C(vkQueueSubmit(Q,1,&si,0)); fflush(0); _exit(0);
}
