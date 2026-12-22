/* LGPL-3.0-or-later */
#include <vulkan/vulkan.h>

#include <SDL3/SDL_vulkan.h>

#include "draw.h"
#include "pogue_overlay_vulkan.h"

#define FRAMES 2
#define MOST_IMAGES 8

#define CHECK(call) do { VkResult r_ = (call); if (r_) { SDL_Log("%s: %d", #call, r_); return false; } } while (0)

static SDL_Window *window;
static VkInstance instance;
static VkDebugUtilsMessengerEXT messenger;
static VkSurfaceKHR surface;
static VkPhysicalDevice physical;
static VkDevice device;
static VkQueue queue;
static uint32_t family;
static VkCommandPool pool;
static VkCommandBuffer commands[FRAMES];
static VkFence fences[FRAMES];
static VkSemaphore acquired[FRAMES], drawn[MOST_IMAGES];
static VkRenderPass pass;
static VkSwapchainKHR swapchain;
static VkExtent2D extent;
static uint32_t image_count, frame_index;
static VkImage images[MOST_IMAGES];
static VkImageView views[MOST_IMAGES];
static VkFramebuffer framebuffers[MOST_IMAGES];
static PogueOverlayVulkan *layers;

static VKAPI_ATTR VkBool32 VKAPI_CALL complain(VkDebugUtilsMessageSeverityFlagBitsEXT severity,
                                               VkDebugUtilsMessageTypeFlagsEXT type,
                                               const VkDebugUtilsMessengerCallbackDataEXT *data, void *user)
{
    (void)severity, (void)type, (void)user;
    SDL_Log("validation: %s", data->pMessage);
    return VK_FALSE;
}

static bool start_device(bool validate)
{
    VkApplicationInfo app = { VK_STRUCTURE_TYPE_APPLICATION_INFO };
    VkInstanceCreateInfo info = { VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO };
    VkDebugUtilsMessengerCreateInfoEXT debug = { VK_STRUCTURE_TYPE_DEBUG_UTILS_MESSENGER_CREATE_INFO_EXT };
    VkDeviceQueueCreateInfo queues = { VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO };
    VkDeviceCreateInfo dev = { VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO };
    const char *layer = "VK_LAYER_KHRONOS_validation", *swap = VK_KHR_SWAPCHAIN_EXTENSION_NAME;
    const char *extensions[16];
    Uint32 i, count = 0;
    char const *const *wanted = SDL_Vulkan_GetInstanceExtensions(&count);
    VkPhysicalDevice devices[8];
    uint32_t device_count = 8;
    float priority = 1;

    if (!wanted || count > 15) return false;
    for (i = 0; i < count; i++) extensions[i] = wanted[i];
    if (validate) extensions[count++] = VK_EXT_DEBUG_UTILS_EXTENSION_NAME;
    app.apiVersion = VK_API_VERSION_1_1;
    info.pApplicationInfo = &app;
    info.enabledExtensionCount = count;
    info.ppEnabledExtensionNames = extensions;
    if (validate)
    {
        info.enabledLayerCount = 1;
        info.ppEnabledLayerNames = &layer;
    }
    CHECK(vkCreateInstance(&info, NULL, &instance));
    if (validate)
    {
        PFN_vkCreateDebugUtilsMessengerEXT create =
            (PFN_vkCreateDebugUtilsMessengerEXT)vkGetInstanceProcAddr(instance, "vkCreateDebugUtilsMessengerEXT");

        debug.messageSeverity = VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT | VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT;
        debug.messageType = VK_DEBUG_UTILS_MESSAGE_TYPE_VALIDATION_BIT_EXT;
        debug.pfnUserCallback = complain;
        CHECK(create(instance, &debug, NULL, &messenger));
    }
    if (!SDL_Vulkan_CreateSurface(window, instance, NULL, &surface)) return false;
    if (vkEnumeratePhysicalDevices(instance, &device_count, devices) < 0) return false;
    for (i = 0; i < device_count && !physical; i++)
    {
        VkQueueFamilyProperties families[16];
        uint32_t family_count = 16;
        VkBool32 shows;

        vkGetPhysicalDeviceQueueFamilyProperties(devices[i], &family_count, families);
        for (family = 0; family < family_count; family++)
        {
            shows = VK_FALSE;
            vkGetPhysicalDeviceSurfaceSupportKHR(devices[i], family, surface, &shows);
            if (!shows || !(families[family].queueFlags & VK_QUEUE_GRAPHICS_BIT)) continue;
            physical = devices[i];
            break;
        }
    }
    if (!physical) return SDL_SetError("no Vulkan device can draw into this window");
    queues.queueFamilyIndex = family;
    queues.queueCount = 1;
    queues.pQueuePriorities = &priority;
    dev.queueCreateInfoCount = 1;
    dev.pQueueCreateInfos = &queues;
    dev.enabledExtensionCount = 1;
    dev.ppEnabledExtensionNames = &swap;
    CHECK(vkCreateDevice(physical, &dev, NULL, &device));
    vkGetDeviceQueue(device, family, 0, &queue);
    return true;
}

static bool start_pass(void)
{
    VkAttachmentDescription colour = { 0 };
    VkAttachmentReference reference = { 0, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL };
    VkSubpassDescription subpass = { 0 };
    VkSubpassDependency after = { VK_SUBPASS_EXTERNAL, 0, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
                                  VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, 0,
                                  VK_ACCESS_COLOR_ATTACHMENT_READ_BIT | VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, 0 };
    VkRenderPassCreateInfo info = { VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO };

    colour.format = VK_FORMAT_B8G8R8A8_UNORM;
    colour.samples = VK_SAMPLE_COUNT_1_BIT;
    colour.loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
    colour.stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE;
    colour.stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
    colour.finalLayout = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR;
    subpass.pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS;
    subpass.colorAttachmentCount = 1;
    subpass.pColorAttachments = &reference;
    info.attachmentCount = info.subpassCount = info.dependencyCount = 1;
    info.pAttachments = &colour;
    info.pSubpasses = &subpass;
    info.pDependencies = &after;
    CHECK(vkCreateRenderPass(device, &info, NULL, &pass));
    return true;
}

static void stop_swapchain(void)
{
    uint32_t i;

    vkDeviceWaitIdle(device);
    for (i = 0; i < image_count; i++)
    {
        vkDestroyFramebuffer(device, framebuffers[i], NULL);
        vkDestroyImageView(device, views[i], NULL);
    }
    image_count = 0;
}

static bool start_swapchain(int width, int height)
{
    VkSwapchainCreateInfoKHR info = { VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR };
    VkSwapchainKHR old = swapchain;
    VkSurfaceCapabilitiesKHR can;
    uint32_t i;

    stop_swapchain();
    CHECK(vkGetPhysicalDeviceSurfaceCapabilitiesKHR(physical, surface, &can));
    extent = can.currentExtent;
    if (extent.width == UINT32_MAX)
    {
        extent.width = width;
        extent.height = height;
    }
    if (!extent.width || !extent.height) return false;
    info.surface = surface;
    info.minImageCount = SDL_max(can.minImageCount, 2);
    info.imageFormat = VK_FORMAT_B8G8R8A8_UNORM;
    info.imageColorSpace = VK_COLOR_SPACE_SRGB_NONLINEAR_KHR;
    info.imageExtent = extent;
    info.imageArrayLayers = 1;
    info.imageUsage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
    info.preTransform = can.currentTransform;
    info.compositeAlpha = can.supportedCompositeAlpha & VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR
        ? VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR : VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR;
    info.presentMode = VK_PRESENT_MODE_FIFO_KHR;
    info.clipped = VK_TRUE;
    info.oldSwapchain = old;
    CHECK(vkCreateSwapchainKHR(device, &info, NULL, &swapchain));
    vkDestroySwapchainKHR(device, old, NULL);
    image_count = MOST_IMAGES;
    CHECK(vkGetSwapchainImagesKHR(device, swapchain, &image_count, images));
    for (i = 0; i < image_count; i++)
    {
        VkImageViewCreateInfo view = { VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO };
        VkFramebufferCreateInfo target = { VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO };

        view.image = images[i];
        view.viewType = VK_IMAGE_VIEW_TYPE_2D;
        view.format = info.imageFormat;
        view.subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
        view.subresourceRange.levelCount = view.subresourceRange.layerCount = 1;
        CHECK(vkCreateImageView(device, &view, NULL, &views[i]));
        target.renderPass = pass;
        target.attachmentCount = 1;
        target.pAttachments = &views[i];
        target.width = extent.width;
        target.height = extent.height;
        target.layers = 1;
        CHECK(vkCreateFramebuffer(device, &target, NULL, &framebuffers[i]));
    }
    return true;
}

static bool start(SDL_Window *w, bool validate)
{
    VkCommandPoolCreateInfo pools = { VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO };
    VkCommandBufferAllocateInfo buffers = { VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO };
    VkFenceCreateInfo fence = { VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, NULL, VK_FENCE_CREATE_SIGNALED_BIT };
    VkSemaphoreCreateInfo semaphore = { VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO };
    PogueOverlayVulkanSetup setup = { 0 };
    int i;

    window = w;
    if (!start_device(validate) || !start_pass()) return false;
    pools.flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT;
    pools.queueFamilyIndex = family;
    CHECK(vkCreateCommandPool(device, &pools, NULL, &pool));
    buffers.commandPool = pool;
    buffers.commandBufferCount = FRAMES;
    CHECK(vkAllocateCommandBuffers(device, &buffers, commands));
    for (i = 0; i < FRAMES; i++)
    {
        CHECK(vkCreateFence(device, &fence, NULL, &fences[i]));
        CHECK(vkCreateSemaphore(device, &semaphore, NULL, &acquired[i]));
    }
    for (i = 0; i < MOST_IMAGES; i++) CHECK(vkCreateSemaphore(device, &semaphore, NULL, &drawn[i]));
    setup.instance = instance;
    setup.physical = physical;
    setup.device = device;
    setup.get_instance_proc = vkGetInstanceProcAddr;
    setup.frames = FRAMES;
    setup.render_pass = pass;
    return (layers = pogue_overlay_vulkan_new(&setup)) != NULL;
}

/* ---- reading a picture back */

static VkBuffer read_buffer;
static VkDeviceMemory read_memory;

static bool copy_back(VkCommandBuffer c, VkImage image)
{
    VkBufferCreateInfo info = { VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO };
    VkMemoryAllocateInfo allocate = { VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO };
    VkImageMemoryBarrier barrier = { VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER };
    VkBufferImageCopy copy = { 0 };
    VkMemoryRequirements need;
    VkPhysicalDeviceMemoryProperties memory;
    VkMemoryPropertyFlags want = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;

    info.size = (VkDeviceSize)extent.width * extent.height * 4;
    info.usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT;
    CHECK(vkCreateBuffer(device, &info, NULL, &read_buffer));
    vkGetBufferMemoryRequirements(device, read_buffer, &need);
    vkGetPhysicalDeviceMemoryProperties(physical, &memory);
    allocate.allocationSize = need.size;
    while (allocate.memoryTypeIndex < memory.memoryTypeCount &&
           (!(need.memoryTypeBits & (1u << allocate.memoryTypeIndex)) ||
            (memory.memoryTypes[allocate.memoryTypeIndex].propertyFlags & want) != want))
        allocate.memoryTypeIndex++;
    CHECK(vkAllocateMemory(device, &allocate, NULL, &read_memory));
    CHECK(vkBindBufferMemory(device, read_buffer, read_memory, 0));
    barrier.srcAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
    barrier.dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT;
    barrier.oldLayout = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR;
    barrier.newLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
    barrier.srcQueueFamilyIndex = barrier.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    barrier.image = image;
    barrier.subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    barrier.subresourceRange.levelCount = barrier.subresourceRange.layerCount = 1;
    vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0,
                         NULL, 1, &barrier);
    copy.imageSubresource.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    copy.imageSubresource.layerCount = 1;
    copy.imageExtent.width = extent.width;
    copy.imageExtent.height = extent.height;
    copy.imageExtent.depth = 1;
    vkCmdCopyImageToBuffer(c, image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, read_buffer, 1, &copy);
    barrier.srcAccessMask = VK_ACCESS_TRANSFER_READ_BIT;
    barrier.dstAccessMask = 0;
    barrier.oldLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
    barrier.newLayout = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR;
    vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, 0, 0, NULL, 0, NULL, 1,
                         &barrier);
    return true;
}

static SDL_Surface *read_back(void)
{
    SDL_Surface *shot = SDL_CreateSurface(extent.width, extent.height, SDL_PIXELFORMAT_BGRX32);
    void *pixels;
    uint32_t y;

    vkDeviceWaitIdle(device);
    if (shot && !vkMapMemory(device, read_memory, 0, VK_WHOLE_SIZE, 0, &pixels))
        for (y = 0; y < extent.height; y++)
            SDL_memcpy((Uint8 *)shot->pixels + y * shot->pitch, (Uint8 *)pixels + (size_t)y * extent.width * 4,
                       (size_t)extent.width * 4);
    vkDestroyBuffer(device, read_buffer, NULL);
    vkFreeMemory(device, read_memory, NULL);
    return shot;
}

static SDL_Surface *draw(Frame *f)
{
    VkCommandBufferBeginInfo begin = { VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
    VkRenderPassBeginInfo render = { VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO };
    VkSubmitInfo submit = { VK_STRUCTURE_TYPE_SUBMIT_INFO };
    VkPresentInfoKHR present = { VK_STRUCTURE_TYPE_PRESENT_INFO_KHR };
    VkPipelineStageFlags wait = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
    VkClearValue clear = { { { 0, 0, 0, 1 } } };
    VkCommandBuffer c = commands[frame_index];
    SDL_Surface *shot = NULL;
    VkResult result;
    uint32_t image;
    Uint64 before;
    int i;

    f->overlay_ms = 0;
    vkWaitForFences(device, 1, &fences[frame_index], VK_TRUE, UINT64_MAX);
    if ((!image_count || (int)extent.width != f->width || (int)extent.height != f->height) &&
        !start_swapchain(f->width, f->height)) return NULL;
    result = vkAcquireNextImageKHR(device, swapchain, UINT64_MAX, acquired[frame_index], VK_NULL_HANDLE, &image);
    if (result == VK_ERROR_OUT_OF_DATE_KHR)
    {
        stop_swapchain();
        return NULL;
    }
    vkResetFences(device, 1, &fences[frame_index]);
    begin.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    vkBeginCommandBuffer(c, &begin);
    before = SDL_GetTicksNS();
    if (f->overlay) pogue_overlay_vulkan_prepare(layers, f->overlay, c, frame_index);
    f->overlay_ms = (SDL_GetTicksNS() - before) / 1e6;
    render.renderPass = pass;
    render.framebuffer = framebuffers[image];
    render.renderArea.extent = extent;
    render.clearValueCount = 1;
    render.pClearValues = &clear;
    vkCmdBeginRenderPass(c, &render, VK_SUBPASS_CONTENTS_INLINE);
    for (i = 0; i < f->block_count; i++)
    {
        const Block *b = &f->blocks[i];
        VkClearAttachment colour = { VK_IMAGE_ASPECT_COLOR_BIT, 0, { { { b->red, b->green, b->blue, 1 } } } };
        VkClearRect at = { { { b->at.x, b->at.y }, { b->at.w, b->at.h } }, 0, 1 };

        if (b->at.x + b->at.w <= (int)extent.width && b->at.y + b->at.h <= (int)extent.height)
            vkCmdClearAttachments(c, 1, &colour, 1, &at);
    }
    before = SDL_GetTicksNS();
    if (f->overlay) pogue_overlay_vulkan_draw(layers, c, extent.width, extent.height);
    f->overlay_ms += (SDL_GetTicksNS() - before) / 1e6;
    vkCmdEndRenderPass(c);
    if (f->shot) f->shot = copy_back(c, images[image]);
    vkEndCommandBuffer(c);
    submit.waitSemaphoreCount = submit.commandBufferCount = submit.signalSemaphoreCount = 1;
    submit.pWaitSemaphores = &acquired[frame_index];
    submit.pWaitDstStageMask = &wait;
    submit.pCommandBuffers = &c;
    submit.pSignalSemaphores = &drawn[image];
    vkQueueSubmit(queue, 1, &submit, fences[frame_index]);
    if (f->shot) shot = read_back();
    present.waitSemaphoreCount = present.swapchainCount = 1;
    present.pWaitSemaphores = &drawn[image];
    present.pSwapchains = &swapchain;
    present.pImageIndices = &image;
    if (vkQueuePresentKHR(queue, &present) == VK_ERROR_OUT_OF_DATE_KHR) stop_swapchain();
    frame_index = (frame_index + 1) % FRAMES;
    return shot;
}

static void stop(void)
{
    int i;

    if (device)
    {
        stop_swapchain();
        pogue_overlay_vulkan_free(layers);
        vkDestroySwapchainKHR(device, swapchain, NULL);
        vkDestroyRenderPass(device, pass, NULL);
        for (i = 0; i < FRAMES; i++)
        {
            vkDestroyFence(device, fences[i], NULL);
            vkDestroySemaphore(device, acquired[i], NULL);
        }
        for (i = 0; i < MOST_IMAGES; i++) vkDestroySemaphore(device, drawn[i], NULL);
        vkDestroyCommandPool(device, pool, NULL);
        vkDestroyDevice(device, NULL);
    }
    if (!instance) return;
    if (messenger)
        ((PFN_vkDestroyDebugUtilsMessengerEXT)vkGetInstanceProcAddr(instance, "vkDestroyDebugUtilsMessengerEXT"))(
            instance, messenger, NULL);
    vkDestroySurfaceKHR(instance, surface, NULL);
    vkDestroyInstance(instance, NULL);
}

const Drawer draw_vulkan = { "Vulkan", SDL_WINDOW_VULKAN, start, draw, stop };
