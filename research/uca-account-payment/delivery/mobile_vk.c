// One synchronous compute queue per qualification process. No driver fallback.
#include "kernels.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <vulkan/vulkan.h>
#define VK(x)                                                                  \
  do {                                                                         \
    VkResult err = (x);                                                        \
    if (err != VK_SUCCESS) {                                                   \
      fprintf(stderr, "Vulkan line %d status %d\n", __LINE__, err);            \
      abort();                                                                 \
    }                                                                          \
  } while (0)
static VkDevice dev;
static VkPhysicalDevice gpu;
static VkInstance instance;
static VkQueue queue;
static VkCommandPool pool;
static VkCommandBuffer cmd;
static VkDescriptorSetLayout layout;
static VkPipelineLayout pipeLayout;
static VkPipeline pipes[2];
static VkDescriptorPool descriptors;
static VkDescriptorSet set;
static VkQueryPool queries;
static uint32_t bits;
static float period;
static VkPhysicalDeviceLimits limits;
typedef struct {
  VkBuffer buf;
  VkDeviceMemory mem;
  void *host;
  size_t size;
} Slot;
static Slot slots[3];
static VkFence fence;
static uint64_t profile[7];
static uint64_t tick(void) {
  struct timespec t;
  if (clock_gettime(CLOCK_MONOTONIC, &t))
    abort();
  return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}
static void mark(unsigned i, uint64_t *t) {
  uint64_t now = tick();
  profile[i] += now - *t;
  *t = now;
}
void nv_profile(uint64_t *out) {
  memcpy(out, profile, sizeof(profile));
  memset(profile, 0, sizeof(profile));
}
static void clear(Slot *s) {
  if (!s->size)
    return;
  memset(s->host, 0, s->size);
  vkUnmapMemory(dev, s->mem);
  vkDestroyBuffer(dev, s->buf, NULL);
  vkFreeMemory(dev, s->mem, NULL);
  *s = (Slot){0};
}
static void reserve(Slot *s, size_t bytes) {
  if (s->size >= bytes)
    return;
  clear(s);
  VkBufferCreateInfo info = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
                             .size = bytes,
                             .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT};
  VK(vkCreateBuffer(dev, &info, NULL, &s->buf));
  VkMemoryRequirements req;
  vkGetBufferMemoryRequirements(dev, s->buf, &req);
  VkPhysicalDeviceMemoryProperties mem;
  vkGetPhysicalDeviceMemoryProperties(gpu, &mem);
  uint32_t flags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                   VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
  uint32_t i = 0;
  while (i < mem.memoryTypeCount &&
         (!(req.memoryTypeBits & (1u << i)) ||
          (mem.memoryTypes[i].propertyFlags & flags) != flags))
    ++i;
  if (i == mem.memoryTypeCount)
    abort();
  VkMemoryAllocateInfo alloc = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
                                .allocationSize = req.size,
                                .memoryTypeIndex = i};
  VK(vkAllocateMemory(dev, &alloc, NULL, &s->mem));
  VK(vkBindBufferMemory(dev, s->buf, s->mem, 0));
  VK(vkMapMemory(dev, s->mem, 0, bytes, 0, &s->host));
  s->size = bytes;
}
// The single queue has finished the previous submit before mapping is borrowed.
void *nv_stage(size_t bytes) {
  uint64_t t = tick();
  if (!bytes || bytes > limits.maxStorageBufferRange)
    abort();
  reserve(slots, bytes);
  mark(1, &t);
  return slots->host;
}
void nv_open(void) {
  VkInstanceCreateInfo ci = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
  VK(vkCreateInstance(&ci, NULL, &instance));
  uint32_t n = 1;
  VK(vkEnumeratePhysicalDevices(instance, &n, &gpu));
  if (!n)
    abort();
  VkPhysicalDeviceProperties props;
  vkGetPhysicalDeviceProperties(gpu, &props);
  limits = props.limits;
  period = props.limits.timestampPeriod;
  VkPhysicalDeviceFeatures features;
  vkGetPhysicalDeviceFeatures(gpu, &features);
  vkGetPhysicalDeviceQueueFamilyProperties(gpu, &n, NULL);
  VkQueueFamilyProperties qp[n];
  vkGetPhysicalDeviceQueueFamilyProperties(gpu, &n, qp);
  uint32_t i = 0;
  while (i < n && !(qp[i].queueFlags & VK_QUEUE_COMPUTE_BIT))
    i++;
  if (i == n)
    abort();
  bits = qp[i].timestampValidBits;
  fprintf(stderr,
          "Vulkan device=%s driver=%u shaderInt64=%u timestamp_bits=%u\n",
          props.deviceName, props.driverVersion, features.shaderInt64, bits);
  float priority = 1;
  VkDeviceQueueCreateInfo q = {.sType =
                                   VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
                               .queueFamilyIndex = i,
                               .queueCount = 1,
                               .pQueuePriorities = &priority};
  VkDeviceCreateInfo dc = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
                           .queueCreateInfoCount = 1,
                           .pQueueCreateInfos = &q};
  VK(vkCreateDevice(gpu, &dc, NULL, &dev));
  vkGetDeviceQueue(dev, i, 0, &queue);
  VkCommandPoolCreateInfo pc = {.sType =
                                    VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                                .queueFamilyIndex = i};
  VK(vkCreateCommandPool(dev, &pc, NULL, &pool));
  VkCommandBufferAllocateInfo ca = {
      .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
      .commandPool = pool,
      .commandBufferCount = 1};
  VK(vkAllocateCommandBuffers(dev, &ca, &cmd));
  VkDescriptorSetLayoutBinding b[3];
  for (i = 0; i < 3; i++)
    b[i] = (VkDescriptorSetLayoutBinding){i, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                                          1, VK_SHADER_STAGE_COMPUTE_BIT, NULL};
  VkDescriptorSetLayoutCreateInfo lc = {
      .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
      .bindingCount = 3,
      .pBindings = b};
  VK(vkCreateDescriptorSetLayout(dev, &lc, NULL, &layout));
  VkPushConstantRange range = {VK_SHADER_STAGE_COMPUTE_BIT, 0, 12};
  VkPipelineLayoutCreateInfo pl = {
      .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
      .setLayoutCount = 1,
      .pSetLayouts = &layout,
      .pushConstantRangeCount = 1,
      .pPushConstantRanges = &range};
  VK(vkCreatePipelineLayout(dev, &pl, NULL, &pipeLayout));
  VkDescriptorPoolSize size = {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 3};
  VkDescriptorPoolCreateInfo dp = {
      .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
      .maxSets = 1,
      .poolSizeCount = 1,
      .pPoolSizes = &size};
  VK(vkCreateDescriptorPool(dev, &dp, NULL, &descriptors));
  VkDescriptorSetAllocateInfo da = {
      .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
      .descriptorPool = descriptors,
      .descriptorSetCount = 1,
      .pSetLayouts = &layout};
  VK(vkAllocateDescriptorSets(dev, &da, &set));
  if (bits) {
    VkQueryPoolCreateInfo qc = {.sType =
                                    VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                                .queryType = VK_QUERY_TYPE_TIMESTAMP,
                                .queryCount = 2};
    VK(vkCreateQueryPool(dev, &qc, NULL, &queries));
  }
}
static void pipeline(unsigned op) {
  VkShaderModuleCreateInfo sm = {
      .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
      .pCode = op ? msm : fft,
      .codeSize = op ? sizeof(msm) : sizeof(fft)};
  VkShaderModule shader;
  VK(vkCreateShaderModule(dev, &sm, NULL, &shader));
  VkComputePipelineCreateInfo cp = {
      .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
      .stage = {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                .stage = VK_SHADER_STAGE_COMPUTE_BIT,
                .module = shader,
                .pName = "main"},
      .layout = pipeLayout};
  VK(vkCreateComputePipelines(dev, VK_NULL_HANDLE, 1, &cp, NULL, pipes + op));
  vkDestroyShaderModule(dev, shader, NULL);
}
// This CLI has one serialized queue. Count actual commands separately
// from FFT columns and submissions; report only after the queue completes.
static uint64_t dispatch_count;
uint64_t nv_dispatch_count(void) { return dispatch_count; }
static void dispatch(uint32_t n, uint32_t arg, uint32_t op, uint32_t groups,
                     uint32_t columns) {
  uint32_t words[] = {n, arg, op};
  vkCmdPushConstants(cmd, pipeLayout, VK_SHADER_STAGE_COMPUTE_BIT, 0, 12,
                     words);
  vkCmdDispatch(cmd, groups, columns, 1);
  ++dispatch_count;
  VkMemoryBarrier b = {.sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
                       .srcAccessMask = VK_ACCESS_SHADER_WRITE_BIT,
                       .dstAccessMask = VK_ACCESS_SHADER_READ_BIT |
                                        VK_ACCESS_SHADER_WRITE_BIT |
                                        VK_ACCESS_HOST_READ_BIT};
  vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
                       VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT |
                           VK_PIPELINE_STAGE_HOST_BIT,
                       0, 1, &b, 0, NULL, 0, NULL);
}
void nv_warm(void) {
  uint64_t t = tick();
  pipeline(0);
  VkFenceCreateInfo f = {.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
  VK(vkCreateFence(dev, &f, NULL, &fence));
  fprintf(stderr, "pipeline_prepare_us=%llu\n",
          (unsigned long long)((tick() - t) / 1000));
}
typedef struct Roots {
  Slot buffer;
  unsigned id;
  struct Roots *next;
} Roots;
static Roots *cache;
uint64_t nv_run(uint32_t op, uint32_t n, uint32_t k, void *data, size_t bytes,
                void *aux, size_t extra, void *out, size_t len, unsigned id) {
  if (!n || op > 1 || bytes > limits.maxStorageBufferRange ||
      extra > limits.maxStorageBufferRange ||
      len > limits.maxStorageBufferRange)
    abort();
  uint32_t cols = op ? 1 : bytes / (32ull * n);
  if (!cols || cols > limits.maxComputeWorkGroupCount[1] ||
      (!op &&
       (len != bytes || bytes != 32ull * n * cols || extra != 16ull * n)) ||
      (op && id))
    abort();
  uint64_t t0 = tick();
  if (!pipes[op])
    pipeline(op);
  mark(0, &t0);
  reserve(slots, bytes);
  Slot *table = slots + 1;
  if (id) {
    Roots *r = cache;
    while (r && r->id != id)
      r = r->next;
    if (!r) {
      r = calloc(1, sizeof(*r));
      if (!r)
        abort();
      r->id = id;
      r->next = cache;
      cache = r;
      reserve(&r->buffer, extra);
      memcpy(r->buffer.host, aux, extra);
    }
    table = &r->buffer;
    if (table->size != extra)
      abort();
  } else {
    reserve(table, extra);
    memcpy(table->host, aux, extra);
  }
  reserve(slots + 2, op ? len : 4);
  mark(1, &t0);
  if (data)
    memcpy(slots[0].host, data, bytes);
  else if (!fence || op || !out)
    abort();
  mark(2, &t0);
  for (unsigned i = 0; i < 3; i++) {
    Slot *slot = i == 1 ? table : slots + i;
    VkDescriptorBufferInfo db = {slot->buf, 0, slot->size};
    VkWriteDescriptorSet w = {.sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
                              .dstSet = set,
                              .dstBinding = i,
                              .descriptorCount = 1,
                              .descriptorType =
                                  VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                              .pBufferInfo = &db};
    vkUpdateDescriptorSets(dev, 1, &w, 0, NULL);
  }
  VK(vkResetCommandPool(dev, pool, 0));
  VkCommandBufferBeginInfo begin = {
      .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
      .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
  VK(vkBeginCommandBuffer(cmd, &begin));
  if (bits) {
    vkCmdResetQueryPool(cmd, queries, 0, 2);
    vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, queries, 0);
  }
  vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipes[op]);
  vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipeLayout, 0, 1,
                          &set, 0, NULL);
  if (op)
    dispatch(n, k, 8, (k + 63) / 64, cols);
  else {
    dispatch(n, k, 0, (n + 63) / 64, cols);
    unsigned tile = k < 7 ? k : 7;
    dispatch(n, tile, 1, n >> tile, cols);
    for (unsigned j = tile + 1; j <= k; j++)
      dispatch(n, j, 2, (n + 127) / 128, cols);
  }
  if (bits)
    vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, queries, 1);
  VK(vkEndCommandBuffer(cmd));
  VkSubmitInfo sub = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
                      .commandBufferCount = 1,
                      .pCommandBuffers = &cmd};
  if (fence)
    VK(vkResetFences(dev, 1, &fence));
  mark(3, &t0);
  VK(vkQueueSubmit(queue, 1, &sub, fence));
  mark(4, &t0);
  if (fence) {
    VK(vkWaitForFences(dev, 1, &fence, VK_TRUE, UINT64_MAX));
  } else {
    VK(vkQueueWaitIdle(queue));
  }
  mark(5, &t0);
  if (out)
    memcpy(out, slots[op ? 2 : 0].host, len);
  mark(2, &t0);
  if (!bits)
    return 0;
  uint64_t t[2];
  VK(vkGetQueryPoolResults(dev, queries, 0, 2, sizeof(t), t, 8,
                           VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT));
  mark(6, &t0);
  return (uint64_t)(((t[1] - t[0]) & (UINT64_MAX >> (64 - bits))) *
                    (double)period);
}
void nv_close(void) {
  while (cache) {
    Roots *r = cache;
    cache = r->next;
    clear(&r->buffer);
    free(r);
  }
  for (int i = 0; i < 3; i++)
    clear(slots + i);
  for (int i = 0; i < 2; i++)
    vkDestroyPipeline(dev, pipes[i], NULL);
  vkDestroyFence(dev, fence, NULL);
  vkDestroyQueryPool(dev, queries, NULL);
  vkDestroyDescriptorPool(dev, descriptors, NULL);
  vkDestroyPipelineLayout(dev, pipeLayout, NULL);
  vkDestroyDescriptorSetLayout(dev, layout, NULL);
  vkDestroyCommandPool(dev, pool, NULL);
  vkDestroyDevice(dev, NULL);
  vkDestroyInstance(instance, NULL);
}
