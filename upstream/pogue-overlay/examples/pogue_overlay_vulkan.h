/* Draws pogue-overlay's layers with Vulkan 1.0 or later. An example to copy into a host and change.
 * LGPL-3.0-or-later. */
#ifndef POGUE_OVERLAY_VULKAN_H
#define POGUE_OVERLAY_VULKAN_H

#include <vulkan/vulkan.h>

#include "pogue_overlay.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct PogueOverlayVulkan PogueOverlayVulkan;

typedef struct PogueOverlayVulkanSetup {
    VkInstance instance;
    VkPhysicalDevice physical;
    VkDevice device;
    PFN_vkGetInstanceProcAddr get_instance_proc;
    uint32_t frames;                         /* how many frames can be in flight, up to 8 */
    VkRenderPass render_pass;                /* one the drawing is compatible with, its subpass 0, */
    VkFormat color_format;                   /* or without one, for dynamic rendering, the format */
    VkSampleCountFlagBits samples;           /* 0: 1 */
} PogueOverlayVulkanSetup;

/* Null if it can't. The picture drawn into should be UNORM: an sRGB one makes what shines through too light. */
PogueOverlayVulkan *pogue_overlay_vulkan_new(const PogueOverlayVulkanSetup *setup);
/* Once the device has finished with it. */
void pogue_overlay_vulkan_free(PogueOverlayVulkan *vk);

/* Each frame, outside a render pass: records copies of what changed. `frame` is below `frames`, and the device has
 * finished with its last use (its fence was waited for). */
void pogue_overlay_vulkan_prepare(PogueOverlayVulkan *vk, PogueOverlay *overlay, VkCommandBuffer commands, uint32_t frame);
/* Then inside it, last, over a picture of this size. Leaves its own pipeline, viewport and scissor set. */
void pogue_overlay_vulkan_draw(PogueOverlayVulkan *vk, VkCommandBuffer commands, uint32_t width, uint32_t height);

#ifdef __cplusplus
}
#endif

#endif
