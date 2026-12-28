#pragma once

// Render RGB precision and the optional pointer into a VA-owned surface on the
// selected render node. VPP consumes it directly after the draw completes.
struct VaEffects {
    VaImage picture;
    EGLDisplay display = EGL_NO_DISPLAY;
    EGLContext context = EGL_NO_CONTEXT;
    using ImageTarget = void (*)(GLenum, void *);
    ImageTarget bind_image = nullptr;
    GLuint program = 0, screen = 0, pointer = 0;
    uint32_t upload_width = 0, upload_height = 0;
    GLint crop = -1, depth = -1, cursor = -1;

    explicit VaEffects(VADisplay va) : picture(va) {}
    ~VaEffects() {
        // All GL objects are private to this context. The EGL device display
        // can also belong to another session and outlives the worker.
        if (context) eglDestroyContext(display, context);
    }

    struct Scope {
        EGLDisplay display;
        EGLenum api = eglQueryAPI();
        bool active;
        explicit Scope(VaEffects &stage) : display(stage.display) {
            active = eglBindAPI(EGL_OPENGL_API) &&
                     eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, stage.context);
        }
        ~Scope() {
            if (active) eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            eglBindAPI(api);
        }
    };

    static EGLDisplay find_display(const char *node) {
        auto devices = reinterpret_cast<PFNEGLQUERYDEVICESEXTPROC>(eglGetProcAddress("eglQueryDevicesEXT"));
        auto query = reinterpret_cast<PFNEGLQUERYDEVICESTRINGEXTPROC>(eglGetProcAddress("eglQueryDeviceStringEXT"));
        EGLDeviceEXT list[32];
        EGLint count = 0;
        if (!devices || !query || !devices(32, list, &count)) return EGL_NO_DISPLAY;
        for (int i = 0; i < count; ++i) {
            const char *name = query(list[i], EGL_DRM_RENDER_NODE_FILE_EXT);
            if (!name || std::strcmp(name, node) != 0) continue;
            auto result = eglGetPlatformDisplay(EGL_PLATFORM_DEVICE_EXT, list[i], nullptr);
            if (result && eglInitialize(result, nullptr, nullptr)) return result;
        }
        return EGL_NO_DISPLAY;
    }
    bool attach(GLenum type, const char *code) {
        GLuint shader = glCreateShader(type);
        glShaderSource(shader, 1, &code, nullptr);
        glCompileShader(shader);
        GLint ok = 0;
        glGetShaderiv(shader, GL_COMPILE_STATUS, &ok);
        if (ok) glAttachShader(program, shader);
        glDeleteShader(shader);
        return ok;
    }
    bool bind_dma(uint32_t w, uint32_t h, const DmaBuf &dma) const {
        EGLAttrib attrs[] = {
            EGL_WIDTH, w, EGL_HEIGHT, h, EGL_LINUX_DRM_FOURCC_EXT, dma.fourcc,
            EGL_DMA_BUF_PLANE0_FD_EXT, dma.fd, EGL_DMA_BUF_PLANE0_OFFSET_EXT, dma.offset,
            EGL_DMA_BUF_PLANE0_PITCH_EXT, dma.stride,
            EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT, uint32_t(dma.modifier),
            EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT, uint32_t(dma.modifier >> 32), EGL_NONE
        };
        auto image = eglCreateImage(display, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, nullptr, attrs);
        if (!image) return false;
        bind_image(GL_TEXTURE_2D, image);
        eglDestroyImage(display, image);
        return glGetError() == GL_NO_ERROR;
    }
    bool target(uint32_t width, uint32_t height) {
        if (!picture.allocate(width, height, DRM_FORMAT_ARGB8888)) return false;
        VADRMPRIMESurfaceDescriptor desc{};
        if (vaExportSurfaceHandle(picture.display, picture.surface, VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2,
                                  VA_EXPORT_SURFACE_WRITE_ONLY | VA_EXPORT_SURFACE_COMPOSED_LAYERS,
                                  &desc) != VA_STATUS_SUCCESS) return false;
        GLuint texture, framebuffer;
        glGenTextures(1, &texture);
        glBindTexture(GL_TEXTURE_2D, texture);
        auto &layer = desc.layers[0];
        auto &obj = desc.objects[0];
        bool ok = desc.num_layers == 1 && desc.num_objects == 1 && layer.num_planes == 1 &&
                  bind_dma(width, height, {obj.fd, obj.size, layer.offset[0], layer.pitch[0],
                                           layer.drm_format, obj.drm_format_modifier});
        for (unsigned i = 0; i < desc.num_objects; ++i) close(desc.objects[i].fd);
        if (!ok) return false;
        glGenFramebuffers(1, &framebuffer);
        glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
        glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
        return glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
    }
    bool init(const char *node, uint32_t width, uint32_t height) {
        display = find_display(node);
        if (!display) return false;
        EGLenum previous = eglQueryAPI();
        if (!eglBindAPI(EGL_OPENGL_API)) return false;
        context = eglCreateContext(display, EGL_NO_CONFIG_KHR, EGL_NO_CONTEXT, nullptr);
        eglBindAPI(previous);
        if (!context) return false;
        Scope scope(*this);
        if (!scope.active) return false;
        bind_image = reinterpret_cast<ImageTarget>(eglGetProcAddress("glEGLImageTargetTexture2DOES"));
        if (!bind_image || !target(width, height)) return false;
        program = glCreateProgram();
        if (!attach(GL_VERTEX_SHADER, R"glsl(#version 330 core
void main() {
    vec2 uv = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
    gl_Position = vec4(uv * 2.0 - 1.0, 0.0, 1.0);
}
)glsl")) return false;
        if (!attach(GL_FRAGMENT_SHADER, R"glsl(#version 330 core
uniform sampler2D desktop, pointerImage;
uniform vec4 crop;
uniform vec2 outputSize;
uniform ivec4 cursor;
uniform int depth;
out vec4 color;
void main() {
    vec2 p = crop.xy + clamp(gl_FragCoord.xy * crop.zw / outputSize, vec2(0.5), crop.zw - 0.5);
    vec3 rgb = texture(desktop, p / vec2(textureSize(desktop, 0))).rgb;
    ivec2 at = ivec2(p) - cursor.xy;
    if (all(greaterThanEqual(at, ivec2(0))) && all(lessThan(at, cursor.zw))) {
        vec4 pixel = texelFetch(pointerImage, at, 0);
        rgb = mix(rgb, pixel.rgb, pixel.a);
    }
    if (depth < 24) {
        ivec3 bits = ivec3(3, depth == 16 ? 2 : 3, 3);
        ivec3 high = ivec3(round(rgb * 255.0)) >> bits;
        rgb = vec3((high << bits) | (high >> (8 - 2 * bits))) / 255.0;
    }
    color = vec4(rgb, 1.0);
}
)glsl")) return false;
        glLinkProgram(program);
        GLint linked = 0;
        glGetProgramiv(program, GL_LINK_STATUS, &linked);
        if (!linked) return false;
        glUseProgram(program);
        GLuint vao;
        glGenVertexArrays(1, &vao);
        glBindVertexArray(vao);
        glViewport(0, 0, width, height);
        glDisable(GL_DITHER);
        glUniform1i(glGetUniformLocation(program, "desktop"), 0);
        glUniform1i(glGetUniformLocation(program, "pointerImage"), 1);
        glUniform2f(glGetUniformLocation(program, "outputSize"), width, height);
        crop = glGetUniformLocation(program, "crop");
        depth = glGetUniformLocation(program, "depth");
        cursor = glGetUniformLocation(program, "cursor");
        glGenTextures(1, &screen);
        glGenTextures(1, &pointer);
        return glGetError() == GL_NO_ERROR;
    }
    bool render(const Input &src) {
        Scope scope(*this);
        if (!scope.active) return false;
        glActiveTexture(GL_TEXTURE0);
        GLuint imported = 0;
        if (src.dma) {
            glGenTextures(1, &imported);
            glBindTexture(GL_TEXTURE_2D, imported);
            if (!bind_dma(src.width, src.height, *src.dma)) {
                glDeleteTextures(1, &imported);
                return false;
            }
        } else {
            glBindTexture(GL_TEXTURE_2D, screen);
            if (upload_width != src.width || upload_height != src.height) {
                glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, src.width, src.height, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
                upload_width = src.width;
                upload_height = src.height;
            }
            bool bgr = src.fourcc == DRM_FORMAT_XRGB8888 || src.fourcc == DRM_FORMAT_ARGB8888;
            glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, src.width, src.height, bgr ? GL_BGRA : GL_RGBA,
                            GL_UNSIGNED_BYTE, src.pixels);
        }
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        if (src.cursor) {
            glActiveTexture(GL_TEXTURE1);
            glBindTexture(GL_TEXTURE_2D, pointer);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, src.cursor_width, src.cursor_height, 0,
                         GL_RGBA, GL_UNSIGNED_BYTE, src.cursor);
        }
        glUniform4f(crop, src.left, src.top, src.crop_width, src.crop_height);
        glUniform1i(depth, src.depth);
        glUniform4i(cursor, src.cursor_x, src.cursor_y, src.cursor_width, src.cursor_height);
        glDrawArrays(GL_TRIANGLES, 0, 3);
        // The VA consumer and PipeWire producer do not share this GL context.
        glFinish();
        if (imported) glDeleteTextures(1, &imported);
        return glGetError() == GL_NO_ERROR;
    }
};
