/* LGPL-3.0-or-later */
#include "pogue_overlay_vulkan.h"

#include <stdlib.h>
#include <string.h>

/* made from layer.vert and layer.frag by scripts/shaders.sh */
#include "layer_spirv.h"

#define MOST_FRAMES 8
#define LAYERS POGUE_OVERLAY_LAYER_COUNT
/* old textures wait for the frames that use them */
#define MOST_TEXTURES (LAYERS * (MOST_FRAMES + 2))

#define DEVICE_FUNCTIONS(F) \
    F(AllocateDescriptorSets) F(AllocateMemory) F(BindBufferMemory) F(BindImageMemory) F(CmdBindDescriptorSets) \
    F(CmdBindPipeline) F(CmdCopyBufferToImage) F(CmdDraw) F(CmdPipelineBarrier) F(CmdPushConstants) F(CmdSetScissor) \
    F(CmdSetViewport) F(CreateBuffer) F(CreateDescriptorPool) F(CreateDescriptorSetLayout) F(CreateGraphicsPipelines) \
    F(CreateImage) F(CreateImageView) F(CreatePipelineLayout) F(CreateSampler) F(CreateShaderModule) F(DestroyBuffer) \
    F(DestroyDescriptorPool) F(DestroyDescriptorSetLayout) F(DestroyImage) F(DestroyImageView) F(DestroyPipeline) \
    F(DestroyPipelineLayout) F(DestroySampler) F(DestroyShaderModule) F(FreeDescriptorSets) F(FreeMemory) \
    F(GetBufferMemoryRequirements) F(GetImageMemoryRequirements) F(MapMemory) F(UpdateDescriptorSets)

typedef struct Texture {
    VkImage image;
    VkDeviceMemory memory;
    VkImageView view;
    VkDescriptorSet set;
    uint32_t generation;
    bool filled;
    uint32_t frames_left;     /* once it isn't used any more */
} Texture;

typedef struct Staging {
    VkBuffer buffer;
    VkDeviceMemory memory;
    VkDeviceSize size;
    uint8_t *mapped;
} Staging;

struct PogueOverlayVulkan {
#define DECLARE(name) PFN_vk##name name;
    DEVICE_FUNCTIONS(DECLARE)
    VkDevice device;
    VkPhysicalDeviceMemoryProperties memory;
    uint32_t frames;
    VkSampler sampler;
    VkDescriptorSetLayout set_layout;
    VkDescriptorPool pool;
    VkPipelineLayout layout;
    VkPipeline pipeline;
    Staging staging[MOST_FRAMES];
    Texture *now[LAYERS];
    Texture textures[MOST_TEXTURES];
    PogueOverlayLayer layers[LAYERS];
    int count;
};

typedef struct Push {
    float rect[4];
    float opacity;
} Push;

static VkDeviceMemory allocate(PogueOverlayVulkan *vk, const VkMemoryRequirements *need, VkMemoryPropertyFlags want)
{
    VkMemoryAllocateInfo info = { VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO };
    VkDeviceMemory memory = VK_NULL_HANDLE;
    uint32_t i;

    for (i = 0; i < vk->memory.memoryTypeCount; i++)
    {
        if (!(need->memoryTypeBits & (1u << i)) || (vk->memory.memoryTypes[i].propertyFlags & want) != want) continue;
        info.allocationSize = need->size;
        info.memoryTypeIndex = i;
        if (vk->AllocateMemory(vk->device, &info, NULL, &memory) == VK_SUCCESS) return memory;
    }
    return VK_NULL_HANDLE;
}

static void free_staging(PogueOverlayVulkan *vk, Staging *s)
{
    vk->DestroyBuffer(vk->device, s->buffer, NULL);
    vk->FreeMemory(vk->device, s->memory, NULL);
    memset(s, 0, sizeof(*s));
}

static bool make_staging(PogueOverlayVulkan *vk, Staging *s, VkDeviceSize size)
{
    VkBufferCreateInfo info = { VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO };
    VkMemoryRequirements need;

    if (s->size >= size) return true;
    free_staging(vk, s);
    info.size = size;
    info.usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT;
    if (vk->CreateBuffer(vk->device, &info, NULL, &s->buffer)) return false;
    vk->GetBufferMemoryRequirements(vk->device, s->buffer, &need);
    s->memory = allocate(vk, &need, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    if (!s->memory || vk->BindBufferMemory(vk->device, s->buffer, s->memory, 0) ||
        vk->MapMemory(vk->device, s->memory, 0, VK_WHOLE_SIZE, 0, (void **)&s->mapped))
    {
        free_staging(vk, s);
        return false;
    }
    s->size = size;
    return true;
}

static void free_texture(PogueOverlayVulkan *vk, Texture *t)
{
    if (t->set) vk->FreeDescriptorSets(vk->device, vk->pool, 1, &t->set);
    vk->DestroyImageView(vk->device, t->view, NULL);
    vk->DestroyImage(vk->device, t->image, NULL);
    vk->FreeMemory(vk->device, t->memory, NULL);
    memset(t, 0, sizeof(*t));
}

static Texture *make_texture(PogueOverlayVulkan *vk, const PogueOverlayLayer *l)
{
    VkImageCreateInfo image = { VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO };
    VkImageViewCreateInfo view = { VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO };
    VkDescriptorSetAllocateInfo sets = { VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO };
    VkWriteDescriptorSet write = { VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET };
    VkDescriptorImageInfo sampled = { 0 };
    VkMemoryRequirements need;
    Texture *t = NULL;
    int i;

    for (i = 0; i < MOST_TEXTURES && !t; i++)
        if (!vk->textures[i].image) t = &vk->textures[i];
    if (!t) return NULL;
    image.imageType = VK_IMAGE_TYPE_2D;
    image.format = VK_FORMAT_B8G8R8A8_UNORM;
    image.extent.width = l->pixel_width;
    image.extent.height = l->pixel_height;
    image.extent.depth = 1;
    image.mipLevels = image.arrayLayers = 1;
    image.samples = VK_SAMPLE_COUNT_1_BIT;
    image.usage = VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
    if (vk->CreateImage(vk->device, &image, NULL, &t->image))
    {
        t->image = VK_NULL_HANDLE;
        return NULL;
    }
    vk->GetImageMemoryRequirements(vk->device, t->image, &need);
    if (!(t->memory = allocate(vk, &need, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT))) goto failed;
    if (vk->BindImageMemory(vk->device, t->image, t->memory, 0)) goto failed;
    view.image = t->image;
    view.viewType = VK_IMAGE_VIEW_TYPE_2D;
    view.format = image.format;
    view.subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    view.subresourceRange.levelCount = view.subresourceRange.layerCount = 1;
    if (vk->CreateImageView(vk->device, &view, NULL, &t->view)) goto failed;
    sets.descriptorPool = vk->pool;
    sets.descriptorSetCount = 1;
    sets.pSetLayouts = &vk->set_layout;
    if (vk->AllocateDescriptorSets(vk->device, &sets, &t->set)) goto failed;
    sampled.imageView = t->view;
    sampled.imageLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
    write.dstSet = t->set;
    write.descriptorCount = 1;
    write.descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER;
    write.pImageInfo = &sampled;
    vk->UpdateDescriptorSets(vk->device, 1, &write, 0, NULL);
    t->generation = l->generation;
    return t;

failed:
    free_texture(vk, t);
    return NULL;
}

static void turn(PogueOverlayVulkan *vk, VkCommandBuffer commands, Texture *t, bool to_copy)
{
    VkImageMemoryBarrier barrier = { VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER };
    VkPipelineStageFlags shader = VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT, copy = VK_PIPELINE_STAGE_TRANSFER_BIT;

    barrier.srcQueueFamilyIndex = barrier.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    barrier.image = t->image;
    barrier.subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    barrier.subresourceRange.levelCount = barrier.subresourceRange.layerCount = 1;
    if (to_copy)
    {
        barrier.oldLayout = t->filled ? VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL : VK_IMAGE_LAYOUT_UNDEFINED;
        barrier.newLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
        barrier.dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
        vk->CmdPipelineBarrier(commands, shader, copy, 0, 0, NULL, 0, NULL, 1, &barrier);
    }
    else
    {
        barrier.oldLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
        barrier.newLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
        barrier.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
        barrier.dstAccessMask = VK_ACCESS_SHADER_READ_BIT;
        vk->CmdPipelineBarrier(commands, copy, shader, 0, 0, NULL, 0, NULL, 1, &barrier);
        t->filled = true;
    }
}

void pogue_overlay_vulkan_prepare(PogueOverlayVulkan *vk, PogueOverlay *overlay, VkCommandBuffer commands, uint32_t frame)
{
    VkDeviceSize need = 0, whole = 0, offset = 0;
    Staging *staging;
    bool used[LAYERS] = { false };
    int i, y;

    if (!vk) return;
    frame %= vk->frames;
    staging = &vk->staging[frame];
    vk->count = pogue_overlay_layers(overlay, vk->layers);
    for (i = 0; i < MOST_TEXTURES; i++)
        if (vk->textures[i].frames_left && !--vk->textures[i].frames_left) free_texture(vk, &vk->textures[i]);
    for (i = 0; i < vk->count; i++) used[vk->layers[i].id] = true;
    for (i = 0; i < LAYERS; i++)
    {
        if (!vk->now[i] || used[i]) continue;
        vk->now[i]->frames_left = vk->frames + 1;
        vk->now[i] = NULL;
    }
    if (!vk->count)
    {
        /* hidden: its memory goes */
        if (staging->buffer) free_staging(vk, staging);
        return;
    }

    for (i = 0; i < vk->count; i++)
    {
        PogueOverlayLayer *l = &vk->layers[i];
        Texture **now = &vk->now[l->id];

        if (*now && (*now)->generation != l->generation)
        {
            (*now)->frames_left = vk->frames + 1;
            *now = NULL;
        }
        if (!*now) *now = make_texture(vk, l);
        if (*now && !(*now)->filled)
        {
            l->changed_x = l->changed_y = 0;
            l->changed_width = l->pixel_width;
            l->changed_height = l->pixel_height;
        }
        need += (VkDeviceSize)l->changed_width * l->changed_height * 4;
        whole += (VkDeviceSize)l->pixel_width * l->pixel_height * 4;
    }
    if (!need)
    {
        /* left from the menu, and more than what is shown now can need */
        if (staging->size > whole) free_staging(vk, staging);
        return;
    }
    if (!make_staging(vk, staging, need)) return;
    for (i = 0; i < vk->count; i++)
    {
        const PogueOverlayLayer *l = &vk->layers[i];
        VkBufferImageCopy copy = { 0 };
        size_t row = (size_t)l->changed_width * 4;
        Texture *t = vk->now[l->id];

        if (!t || !l->changed_width) continue;
        for (y = 0; y < l->changed_height; y++)
            memcpy(staging->mapped + offset + y * row,
                   l->pixels + (size_t)(l->changed_y + y) * l->pixel_width + l->changed_x, row);
        copy.bufferOffset = offset;
        copy.imageSubresource.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
        copy.imageSubresource.layerCount = 1;
        copy.imageOffset.x = l->changed_x;
        copy.imageOffset.y = l->changed_y;
        copy.imageExtent.width = l->changed_width;
        copy.imageExtent.height = l->changed_height;
        copy.imageExtent.depth = 1;
        turn(vk, commands, t, true);
        vk->CmdCopyBufferToImage(commands, staging->buffer, t->image, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &copy);
        turn(vk, commands, t, false);
        offset += row * l->changed_height;
    }
}

void pogue_overlay_vulkan_draw(PogueOverlayVulkan *vk, VkCommandBuffer commands, uint32_t width, uint32_t height)
{
    VkViewport viewport = { 0, 0, (float)width, (float)height, 0, 1 };
    VkRect2D scissor = { { 0, 0 }, { width, height } };
    int i;

    if (!vk || !vk->count) return;
    vk->CmdBindPipeline(commands, VK_PIPELINE_BIND_POINT_GRAPHICS, vk->pipeline);
    vk->CmdSetViewport(commands, 0, 1, &viewport);
    vk->CmdSetScissor(commands, 0, 1, &scissor);
    for (i = 0; i < vk->count; i++)
    {
        const PogueOverlayLayer *l = &vk->layers[i];
        const Texture *t = vk->now[l->id];
        Push push = { { 2.0f * l->x / width - 1, 2.0f * l->y / height - 1, 2.0f * l->width / width,
                        2.0f * l->height / height }, l->opacity };

        if (!t || !t->filled) continue;
        vk->CmdBindDescriptorSets(commands, VK_PIPELINE_BIND_POINT_GRAPHICS, vk->layout, 0, 1, &t->set, 0, NULL);
        vk->CmdPushConstants(commands, vk->layout, VK_SHADER_STAGE_VERTEX_BIT | VK_SHADER_STAGE_FRAGMENT_BIT, 0,
                             sizeof(push), &push);
        vk->CmdDraw(commands, 4, 1, 0, 0);
    }
}

static VkShaderModule make_shader(PogueOverlayVulkan *vk, const uint32_t *code, size_t size)
{
    VkShaderModuleCreateInfo info = { VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO };
    VkShaderModule module = VK_NULL_HANDLE;

    info.codeSize = size;
    info.pCode = code;
    vk->CreateShaderModule(vk->device, &info, NULL, &module);
    return module;
}

static bool make_pipeline(PogueOverlayVulkan *vk, const PogueOverlayVulkanSetup *setup)
{
    VkPipelineShaderStageCreateInfo stages[2] = { { VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO },
                                                  { VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO } };
    VkPipelineVertexInputStateCreateInfo input = { VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO };
    VkPipelineInputAssemblyStateCreateInfo assembly = { VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO };
    VkPipelineViewportStateCreateInfo viewport = { VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO };
    VkPipelineRasterizationStateCreateInfo raster = { VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO };
    VkPipelineMultisampleStateCreateInfo samples = { VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO };
    VkPipelineDepthStencilStateCreateInfo depth = { VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO };
    VkPipelineColorBlendAttachmentState blend = { 0 };
    VkPipelineColorBlendStateCreateInfo blending = { VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO };
    VkDynamicState states[2] = { VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR };
    VkPipelineDynamicStateCreateInfo dynamic = { VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO };
    VkGraphicsPipelineCreateInfo info = { VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO };
#ifdef VK_VERSION_1_3
    VkPipelineRenderingCreateInfo rendering = { VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO };
#endif
    VkResult result = VK_ERROR_INITIALIZATION_FAILED;

    stages[0].stage = VK_SHADER_STAGE_VERTEX_BIT;
    stages[0].module = make_shader(vk, layer_vert, sizeof(layer_vert));
    stages[1].stage = VK_SHADER_STAGE_FRAGMENT_BIT;
    stages[1].module = make_shader(vk, layer_frag, sizeof(layer_frag));
    stages[0].pName = stages[1].pName = "main";
    assembly.topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP;
    viewport.viewportCount = viewport.scissorCount = 1;
    raster.polygonMode = VK_POLYGON_MODE_FILL;
    raster.lineWidth = 1;
    samples.rasterizationSamples = setup->samples ? setup->samples : VK_SAMPLE_COUNT_1_BIT;
    blend.blendEnable = VK_TRUE;
    blend.srcColorBlendFactor = blend.srcAlphaBlendFactor = VK_BLEND_FACTOR_ONE;
    blend.dstColorBlendFactor = blend.dstAlphaBlendFactor = VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA;
    blend.colorWriteMask = 0xf;
    blending.attachmentCount = 1;
    blending.pAttachments = &blend;
    dynamic.dynamicStateCount = 2;
    dynamic.pDynamicStates = states;
    info.stageCount = 2;
    info.pStages = stages;
    info.pVertexInputState = &input;
    info.pInputAssemblyState = &assembly;
    info.pViewportState = &viewport;
    info.pRasterizationState = &raster;
    info.pMultisampleState = &samples;
    info.pDepthStencilState = &depth;
    info.pColorBlendState = &blending;
    info.pDynamicState = &dynamic;
    info.layout = vk->layout;
    info.renderPass = setup->render_pass;
#ifdef VK_VERSION_1_3
    if (!setup->render_pass)
    {
        rendering.colorAttachmentCount = 1;
        rendering.pColorAttachmentFormats = &setup->color_format;
        info.pNext = &rendering;
    }
#endif
    if (stages[0].module && stages[1].module)
        result = vk->CreateGraphicsPipelines(vk->device, VK_NULL_HANDLE, 1, &info, NULL, &vk->pipeline);
    vk->DestroyShaderModule(vk->device, stages[0].module, NULL);
    vk->DestroyShaderModule(vk->device, stages[1].module, NULL);
    return result == VK_SUCCESS;
}

PogueOverlayVulkan *pogue_overlay_vulkan_new(const PogueOverlayVulkanSetup *setup)
{
    PogueOverlayVulkan *vk = calloc(1, sizeof(*vk));
    PFN_vkGetDeviceProcAddr get =
        (PFN_vkGetDeviceProcAddr)setup->get_instance_proc(setup->instance, "vkGetDeviceProcAddr");
    PFN_vkGetPhysicalDeviceMemoryProperties get_memory =
        (PFN_vkGetPhysicalDeviceMemoryProperties)setup->get_instance_proc(setup->instance,
                                                                          "vkGetPhysicalDeviceMemoryProperties");
    VkSamplerCreateInfo sampler = { VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO };
    VkDescriptorSetLayoutBinding binding = { 0 };
    VkDescriptorSetLayoutCreateInfo set = { VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO };
    VkDescriptorPoolSize size = { VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, MOST_TEXTURES };
    VkDescriptorPoolCreateInfo pool = { VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO };
    VkPushConstantRange push = { VK_SHADER_STAGE_VERTEX_BIT | VK_SHADER_STAGE_FRAGMENT_BIT, 0, sizeof(Push) };
    VkPipelineLayoutCreateInfo layout = { VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO };

    if (!vk || !get || !get_memory)
    {
        free(vk);
        return NULL;
    }
    vk->device = setup->device;
    vk->frames = setup->frames < 1 ? 1 : setup->frames > MOST_FRAMES ? MOST_FRAMES : setup->frames;
#define FIND(name) \
    if (!(vk->name = (PFN_vk##name)get(vk->device, "vk" #name))) { free(vk); return NULL; }
    DEVICE_FUNCTIONS(FIND)
    get_memory(setup->physical, &vk->memory);

    sampler.magFilter = sampler.minFilter = VK_FILTER_LINEAR;
    sampler.addressModeU = sampler.addressModeV = sampler.addressModeW = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE;
    if (vk->CreateSampler(vk->device, &sampler, NULL, &vk->sampler)) goto failed;
    binding.descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER;
    binding.descriptorCount = 1;
    binding.stageFlags = VK_SHADER_STAGE_FRAGMENT_BIT;
    binding.pImmutableSamplers = &vk->sampler;
    set.bindingCount = 1;
    set.pBindings = &binding;
    if (vk->CreateDescriptorSetLayout(vk->device, &set, NULL, &vk->set_layout)) goto failed;
    pool.flags = VK_DESCRIPTOR_POOL_CREATE_FREE_DESCRIPTOR_SET_BIT;
    pool.maxSets = MOST_TEXTURES;
    pool.poolSizeCount = 1;
    pool.pPoolSizes = &size;
    if (vk->CreateDescriptorPool(vk->device, &pool, NULL, &vk->pool)) goto failed;
    layout.setLayoutCount = 1;
    layout.pSetLayouts = &vk->set_layout;
    layout.pushConstantRangeCount = 1;
    layout.pPushConstantRanges = &push;
    if (vk->CreatePipelineLayout(vk->device, &layout, NULL, &vk->layout)) goto failed;
    if (make_pipeline(vk, setup)) return vk;

failed:
    pogue_overlay_vulkan_free(vk);
    return NULL;
}

void pogue_overlay_vulkan_free(PogueOverlayVulkan *vk)
{
    int i;

    if (!vk) return;
    for (i = 0; i < MOST_TEXTURES; i++) free_texture(vk, &vk->textures[i]);
    for (i = 0; i < MOST_FRAMES; i++) free_staging(vk, &vk->staging[i]);
    vk->DestroyPipeline(vk->device, vk->pipeline, NULL);
    vk->DestroyPipelineLayout(vk->device, vk->layout, NULL);
    vk->DestroyDescriptorPool(vk->device, vk->pool, NULL);
    vk->DestroyDescriptorSetLayout(vk->device, vk->set_layout, NULL);
    vk->DestroySampler(vk->device, vk->sampler, NULL);
    free(vk);
}
