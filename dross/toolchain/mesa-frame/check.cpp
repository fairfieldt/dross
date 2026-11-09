#define VK_NO_PROTOTYPES
#include "../target/native-graphics/frame-shaders.h"
#include <stdio.h>
#include <string.h>
#include <vulkan/vulkan.h>
extern "C" PFN_vkVoidFunction radv_GetInstanceProcAddr(VkInstance,
                                                       const char *);
extern "C" int dross_mesa_gpud_initialize(uint32_t);
extern "C" int dross_test_radv_cache_uuid(void *);
extern "C" int dross_mesa_publish_frame(void *, size_t);
static bool device_created;
extern "C" int dross_mesa_has_device() { return device_created; }
struct InstanceLifetime {
  VkInstance &instance;
  ~InstanceLifetime() {
    if (instance && !device_created) {
      auto destroy = (PFN_vkDestroyInstance)radv_GetInstanceProcAddr(
          instance, "vkDestroyInstance");
      destroy(instance, nullptr);
    }
  }
};
#define INSTANCE_FN(name)                                                      \
  auto name = (PFN_##name)radv_GetInstanceProcAddr(instance, #name);           \
  if (!name)                                                                   \
    return 100;
#define DEVICE_FN(name)                                                        \
  auto name = (PFN_##name)vkGetDeviceProcAddr(device, #name);                  \
  if (!name)                                                                   \
    return 101;
#define OK(expr)                                                               \
  do {                                                                         \
    VkResult r = (expr);                                                       \
    if (r != VK_SUCCESS) {                                                     \
      printf("native-mesa-frame: %s failed %d at %d\n", #expr, r, __LINE__);   \
      return __LINE__;                                                         \
    }                                                                          \
  } while (0)
extern "C" int mesa_frame_check(uint32_t gpu) {
  if (dross_mesa_gpud_initialize(gpu) != 0)
    return 4;
  VkInstance instance = VK_NULL_HANDLE;
  INSTANCE_FN(vkCreateInstance)
  VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO};
  app.pApplicationName = "native Mesa frame";
  app.apiVersion = VK_API_VERSION_1_2;
  VkInstanceCreateInfo info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
  info.pApplicationInfo = &app;
  OK(vkCreateInstance(&info, nullptr, &instance));
  InstanceLifetime lifetime{instance};
  INSTANCE_FN(vkEnumeratePhysicalDevices)
  INSTANCE_FN(vkGetPhysicalDeviceProperties)
  INSTANCE_FN(vkGetPhysicalDeviceQueueFamilyProperties)
  INSTANCE_FN(vkGetPhysicalDeviceMemoryProperties)
  INSTANCE_FN(vkCreateDevice)
  INSTANCE_FN(vkDestroyInstance)
  INSTANCE_FN(vkGetDeviceProcAddr) uint32_t count = 1;
  VkPhysicalDevice physical = VK_NULL_HANDLE;
  OK(vkEnumeratePhysicalDevices(instance, &count, &physical));
  if (count != 1)
    return 5;
  VkPhysicalDeviceProperties properties;
  vkGetPhysicalDeviceProperties(physical, &properties);
  printf("native-mesa-frame: native RADV device %s PCI %04x:%04x\n",
         properties.deviceName, properties.vendorID, properties.deviceID);
  if (properties.vendorID != 0x1002 || properties.deviceID != 0x6798)
    return 6;
  INSTANCE_FN(vkEnumerateDeviceExtensionProperties)
  VkExtensionProperties extensions[512];
  uint32_t extension_count = 512;
  OK(vkEnumerateDeviceExtensionProperties(physical, nullptr, &extension_count,
                                          extensions));
  for (uint32_t i = 0; i < extension_count; i++) {
    const char *name = extensions[i].extensionName;
    if (!strcmp(name, "VK_KHR_external_memory_fd") ||
        !strcmp(name, "VK_KHR_external_fence_fd") ||
        !strcmp(name, "VK_KHR_external_semaphore_fd") ||
        !strcmp(name, "VK_EXT_external_memory_dma_buf") ||
        !strcmp(name, "VK_EXT_map_memory_placed"))
      return 12;
  }

  uint32_t nq = 0;
  vkGetPhysicalDeviceQueueFamilyProperties(physical, &nq, nullptr);
  if (nq > 32)
    return 7;
  VkQueueFamilyProperties families[32];
  vkGetPhysicalDeviceQueueFamilyProperties(physical, &nq, families);
  uint32_t family = ~0u;
  for (uint32_t i = 0; i < nq; i++)
    if (families[i].queueFlags & VK_QUEUE_GRAPHICS_BIT) {
      family = i;
      break;
    }
  if (family == ~0u)
    return 8;
  float priority = 1;
  VkDeviceQueueCreateInfo qi = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO};
  qi.queueFamilyIndex = family;
  qi.queueCount = 1;
  qi.pQueuePriorities = &priority;
  VkDeviceCreateInfo di = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO};
  di.queueCreateInfoCount = 1;
  di.pQueueCreateInfos = &qi;
  VkDevice device;
  OK(vkCreateDevice(physical, &di, nullptr, &device));
  device_created = true;
  DEVICE_FN(vkGetDeviceQueue)
  DEVICE_FN(vkCreateImage)
  DEVICE_FN(vkGetImageMemoryRequirements)
  DEVICE_FN(vkAllocateMemory)
  DEVICE_FN(vkBindImageMemory)
  DEVICE_FN(vkCreateBuffer)
  DEVICE_FN(vkGetBufferMemoryRequirements)
  DEVICE_FN(vkBindBufferMemory) DEVICE_FN(vkMapMemory) DEVICE_FN(
      vkUnmapMemory) DEVICE_FN(vkCreateImageView) DEVICE_FN(vkCreateRenderPass)
      DEVICE_FN(vkCreateFramebuffer) DEVICE_FN(vkCreateShaderModule) DEVICE_FN(
          vkCreatePipelineLayout) DEVICE_FN(vkCreateGraphicsPipelines)
          DEVICE_FN(vkCreateCommandPool) DEVICE_FN(vkAllocateCommandBuffers)
              DEVICE_FN(vkBeginCommandBuffer) DEVICE_FN(
                  vkCmdBeginRenderPass) DEVICE_FN(vkCmdBindPipeline)
                  DEVICE_FN(vkCmdDraw) DEVICE_FN(vkCmdEndRenderPass) DEVICE_FN(
                      vkCmdPipelineBarrier) DEVICE_FN(vkCmdCopyImageToBuffer)
                      DEVICE_FN(vkEndCommandBuffer) DEVICE_FN(
                          vkCreateFence) DEVICE_FN(vkQueueSubmit)
                          DEVICE_FN(vkWaitForFences) DEVICE_FN(
                              vkDestroyFence) DEVICE_FN(vkDestroyCommandPool)
                              DEVICE_FN(vkDestroyPipeline) DEVICE_FN(
                                  vkDestroyPipelineLayout)
                                  DEVICE_FN(vkDestroyShaderModule) DEVICE_FN(
                                      vkDestroyFramebuffer)
                                      DEVICE_FN(vkDestroyRenderPass) DEVICE_FN(
                                          vkDestroyImageView)
                                          DEVICE_FN(vkDestroyBuffer)
                                              DEVICE_FN(vkDestroyImage)
                                                  DEVICE_FN(vkFreeMemory)
                                                      DEVICE_FN(vkDestroyDevice)
                                                          VkQueue queue;
  vkGetDeviceQueue(device, family, 0, &queue);
  const uint32_t width = 64, height = 64;
  const VkFormat format = VK_FORMAT_R8G8B8A8_UNORM;
  VkImageCreateInfo ii = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
  ii.imageType = VK_IMAGE_TYPE_2D;
  ii.format = format;
  ii.extent = {width, height, 1};
  ii.mipLevels = 1;
  ii.arrayLayers = 1;
  ii.samples = VK_SAMPLE_COUNT_1_BIT;
  ii.tiling = VK_IMAGE_TILING_OPTIMAL;
  ii.usage =
      VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
  ii.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
  VkImage image;
  OK(vkCreateImage(device, &ii, nullptr, &image));
  VkMemoryRequirements ir;
  vkGetImageMemoryRequirements(device, image, &ir);
  VkPhysicalDeviceMemoryProperties memory;
  vkGetPhysicalDeviceMemoryProperties(physical, &memory);
  auto choose = [&](uint32_t bits, VkMemoryPropertyFlags required,
                    VkMemoryPropertyFlags excluded) -> uint32_t {
    for (uint32_t i = 0; i < memory.memoryTypeCount; i++)
      if ((bits & (1u << i)) &&
          (memory.memoryTypes[i].propertyFlags & required) == required &&
          !(memory.memoryTypes[i].propertyFlags & excluded))
        return i;
    return ~0u;
  };
  VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
  ai.allocationSize = ir.size;
  ai.memoryTypeIndex =
      choose(ir.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0);
  if (ai.memoryTypeIndex == ~0u)
    return 9;
  VkDeviceMemory image_memory;
  OK(vkAllocateMemory(device, &ai, nullptr, &image_memory));
  OK(vkBindImageMemory(device, image, image_memory, 0));
  VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
  bi.size = width * height * 4;
  bi.usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT;
  bi.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
  VkBuffer buffer;
  OK(vkCreateBuffer(device, &bi, nullptr, &buffer));
  VkMemoryRequirements br;
  vkGetBufferMemoryRequirements(device, buffer, &br);
  ai.allocationSize = br.size;
  ai.memoryTypeIndex = choose(br.memoryTypeBits,
                              VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                  VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
                              VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
  if (ai.memoryTypeIndex == ~0u)
    return 10;
  printf(
      "native-mesa-frame: readback GTT memory type %u flags %#x bytes %llu\n",
      ai.memoryTypeIndex, memory.memoryTypes[ai.memoryTypeIndex].propertyFlags,
      (unsigned long long)br.size);
  VkDeviceMemory buffer_memory;
  OK(vkAllocateMemory(device, &ai, nullptr, &buffer_memory));
  OK(vkBindBufferMemory(device, buffer, buffer_memory, 0));
  void *mapped = nullptr;
  OK(vkMapMemory(device, buffer_memory, 0, VK_WHOLE_SIZE, 0, &mapped));
  for (uint32_t i = 0; i < width * height * 4; i++)
    ((unsigned char *)mapped)[i] = 0x55;
  VkImageViewCreateInfo vi = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO};
  vi.image = image;
  vi.viewType = VK_IMAGE_VIEW_TYPE_2D;
  vi.format = format;
  vi.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
  VkImageView view;
  OK(vkCreateImageView(device, &vi, nullptr, &view));
  VkAttachmentDescription attachment = {};
  attachment.format = format;
  attachment.samples = VK_SAMPLE_COUNT_1_BIT;
  attachment.loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
  attachment.storeOp = VK_ATTACHMENT_STORE_OP_STORE;
  attachment.stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE;
  attachment.stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
  attachment.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
  attachment.finalLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
  VkAttachmentReference reference = {0,
                                     VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL};
  VkSubpassDescription subpass = {};
  subpass.pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS;
  subpass.colorAttachmentCount = 1;
  subpass.pColorAttachments = &reference;
  VkRenderPassCreateInfo ri = {VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO};
  ri.attachmentCount = 1;
  ri.pAttachments = &attachment;
  ri.subpassCount = 1;
  ri.pSubpasses = &subpass;
  VkRenderPass pass;
  OK(vkCreateRenderPass(device, &ri, nullptr, &pass));
  VkFramebufferCreateInfo fi = {VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO};
  fi.renderPass = pass;
  fi.attachmentCount = 1;
  fi.pAttachments = &view;
  fi.width = width;
  fi.height = height;
  fi.layers = 1;
  VkFramebuffer framebuffer;
  OK(vkCreateFramebuffer(device, &fi, nullptr, &framebuffer));
  VkShaderModuleCreateInfo si = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO};
  si.codeSize = sizeof(vert_spirv);
  si.pCode = vert_spirv;
  VkShaderModule vertex;
  OK(vkCreateShaderModule(device, &si, nullptr, &vertex));
  si.codeSize = sizeof(frag_spirv);
  si.pCode = frag_spirv;
  VkShaderModule fragment;
  OK(vkCreateShaderModule(device, &si, nullptr, &fragment));
  VkPipelineShaderStageCreateInfo stages[2] = {
      {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO},
      {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO}};
  stages[0].stage = VK_SHADER_STAGE_VERTEX_BIT;
  stages[0].module = vertex;
  stages[0].pName = "main";
  stages[1].stage = VK_SHADER_STAGE_FRAGMENT_BIT;
  stages[1].module = fragment;
  stages[1].pName = "main";
  VkPipelineVertexInputStateCreateInfo vertex_input = {
      VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
  VkPipelineInputAssemblyStateCreateInfo assembly = {
      VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO};
  assembly.topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST;
  VkViewport viewport = {0, 0, (float)width, (float)height, 0, 1};
  VkRect2D scissor = {{0, 0}, {width, height}};
  VkPipelineViewportStateCreateInfo vs = {
      VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO};
  vs.viewportCount = 1;
  vs.pViewports = &viewport;
  vs.scissorCount = 1;
  vs.pScissors = &scissor;
  VkPipelineRasterizationStateCreateInfo raster = {
      VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO};
  raster.polygonMode = VK_POLYGON_MODE_FILL;
  raster.cullMode = VK_CULL_MODE_NONE;
  raster.frontFace = VK_FRONT_FACE_COUNTER_CLOCKWISE;
  raster.lineWidth = 1;
  VkPipelineMultisampleStateCreateInfo multi = {
      VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO};
  multi.rasterizationSamples = VK_SAMPLE_COUNT_1_BIT;
  VkPipelineColorBlendAttachmentState blend_attachment = {};
  blend_attachment.colorWriteMask = 15;
  VkPipelineColorBlendStateCreateInfo blend = {
      VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO};
  blend.attachmentCount = 1;
  blend.pAttachments = &blend_attachment;
  VkPipelineLayoutCreateInfo li = {
      VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
  VkPipelineLayout layout;
  OK(vkCreatePipelineLayout(device, &li, nullptr, &layout));
  VkGraphicsPipelineCreateInfo pi = {
      VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO};
  pi.stageCount = 2;
  pi.pStages = stages;
  pi.pVertexInputState = &vertex_input;
  pi.pInputAssemblyState = &assembly;
  pi.pViewportState = &vs;
  pi.pRasterizationState = &raster;
  pi.pMultisampleState = &multi;
  pi.pColorBlendState = &blend;
  pi.layout = layout;
  pi.renderPass = pass;
  VkPipeline pipeline;
  OK(vkCreateGraphicsPipelines(device, VK_NULL_HANDLE, 1, &pi, nullptr,
                               &pipeline));
  VkCommandPoolCreateInfo ci = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
  ci.queueFamilyIndex = family;
  VkCommandPool pool;
  OK(vkCreateCommandPool(device, &ci, nullptr, &pool));
  VkCommandBufferAllocateInfo ca = {
      VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO};
  ca.commandPool = pool;
  ca.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
  ca.commandBufferCount = 1;
  VkCommandBuffer commands;
  OK(vkAllocateCommandBuffers(device, &ca, &commands));
  VkCommandBufferBeginInfo begin = {
      VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
  begin.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
  OK(vkBeginCommandBuffer(commands, &begin));
  VkClearValue clear = {};
  clear.color.float32[3] = 1;
  VkRenderPassBeginInfo rb = {VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO};
  rb.renderPass = pass;
  rb.framebuffer = framebuffer;
  rb.renderArea = scissor;
  rb.clearValueCount = 1;
  rb.pClearValues = &clear;
  vkCmdBeginRenderPass(commands, &rb, VK_SUBPASS_CONTENTS_INLINE);
  vkCmdBindPipeline(commands, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline);
  vkCmdDraw(commands, 3, 1, 0, 0);
  vkCmdEndRenderPass(commands);
  VkImageMemoryBarrier barrier = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER};
  barrier.srcAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
  barrier.dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT;
  barrier.oldLayout = barrier.newLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
  barrier.srcQueueFamilyIndex = barrier.dstQueueFamilyIndex =
      VK_QUEUE_FAMILY_IGNORED;
  barrier.image = image;
  barrier.subresourceRange = vi.subresourceRange;
  vkCmdPipelineBarrier(commands, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
                       VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, nullptr, 0,
                       nullptr, 1, &barrier);
  VkBufferImageCopy copy = {};
  copy.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
  copy.imageExtent = {width, height, 1};
  vkCmdCopyImageToBuffer(commands, image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                         buffer, 1, &copy);
  VkBufferMemoryBarrier host = {VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER};
  host.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
  host.dstAccessMask = VK_ACCESS_HOST_READ_BIT;
  host.srcQueueFamilyIndex = host.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
  host.buffer = buffer;
  host.size = VK_WHOLE_SIZE;
  vkCmdPipelineBarrier(commands, VK_PIPELINE_STAGE_TRANSFER_BIT,
                       VK_PIPELINE_STAGE_HOST_BIT, 0, 0, nullptr, 1, &host, 0,
                       nullptr);
  OK(vkEndCommandBuffer(commands));
  VkFenceCreateInfo fc = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
  VkFence fence;
  OK(vkCreateFence(device, &fc, nullptr, &fence));
  VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO};
  submit.commandBufferCount = 1;
  submit.pCommandBuffers = &commands;
  OK(vkQueueSubmit(queue, 1, &submit, fence));
  OK(vkWaitForFences(device, 1, &fence, VK_TRUE, 1000000000ULL));
  printf("native-mesa-frame: triangle rendered, transfer and host barriers, "
         "GPU fence passed\n");
  if (dross_mesa_publish_frame(mapped, width * height * 4) != 0)
    return 11;
  vkUnmapMemory(device, buffer_memory);
  vkDestroyFence(device, fence, nullptr);
  vkDestroyCommandPool(device, pool, nullptr);
  vkDestroyPipeline(device, pipeline, nullptr);
  vkDestroyPipelineLayout(device, layout, nullptr);
  vkDestroyShaderModule(device, fragment, nullptr);
  vkDestroyShaderModule(device, vertex, nullptr);
  vkDestroyFramebuffer(device, framebuffer, nullptr);
  vkDestroyRenderPass(device, pass, nullptr);
  vkDestroyImageView(device, view, nullptr);
  vkDestroyBuffer(device, buffer, nullptr);
  vkDestroyImage(device, image, nullptr);
  vkFreeMemory(device, buffer_memory, nullptr);
  vkFreeMemory(device, image_memory, nullptr);
  vkDestroyDevice(device, nullptr);
  device_created = false;
  vkDestroyInstance(instance, nullptr);
  instance = VK_NULL_HANDLE;
  printf("native-mesa-frame: independent Memory import acknowledged, Vulkan "
         "objects destroyed\n");
  return 0;
}
extern "C" int mesa_runtime_check() {
  VkInstance instance = VK_NULL_HANDLE;
  INSTANCE_FN(vkCreateInstance)
  VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO};
  app.pApplicationName = "native Mesa runtime check";
  app.apiVersion = VK_API_VERSION_1_2;
  VkInstanceCreateInfo info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
  info.pApplicationInfo = &app;
  OK(vkCreateInstance(&info, nullptr, &instance));
  InstanceLifetime lifetime{instance};
  const char *names[] = {"vkGetPhysicalDeviceProperties2",
                         "vkGetPhysicalDeviceMemoryProperties",
                         "vkGetPhysicalDeviceQueueFamilyProperties",
                         "vkGetPhysicalDeviceExternalSemaphoreProperties",
                         "vkCreateDevice",
                         "vkCreateGraphicsPipelines",
                         "vkCmdDraw",
                         "vkQueueSubmit",
                         "vkWaitForFences"};
  for (const char *name : names) {
    if (!radv_GetInstanceProcAddr(instance, name)) {
      printf("native-mesa-frame: missing required core entrypoint %s\n", name);
      return 15;
    }
  }
  unsigned char first[16] = {}, second[16] = {};
  if (dross_test_radv_cache_uuid(first) || dross_test_radv_cache_uuid(second) ||
      memcmp(first, second, 16))
    return 13;
  unsigned nonzero = 0;
  for (auto byte : first)
    nonzero |= byte;
  if (!nonzero)
    return 14;
  printf(
      "native-mesa-frame: actual RADV cache UUID path passed without a GPU\n");
  printf("native-mesa-frame: Vulkan instance/runtime check passed without a "
         "GPU\n");
  return 0;
}
