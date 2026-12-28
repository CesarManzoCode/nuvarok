// Compila una pareja de sombreadores con el controlador crocus de Mesa y dibuja
// un triángulo contra el aparato falso: Mesa deja ver los binarios y el estado
// 3D que arma para cada generación. Uso: corre vertices.vert pixeles.frag
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES2/gl2.h>
#include <stdio.h>
#include <stdlib.h>

static char *leer(const char *ruta) {
    FILE *f = fopen(ruta, "rb");
    if (!f) { perror(ruta); exit(1); }
    static char texto[2][4096];
    static int n;
    char *t = texto[n++ & 1];
    size_t l = fread(t, 1, 4095, f);
    t[l] = 0;
    fclose(f);
    return t;
}

static GLuint armar(GLenum que, const char *ruta) {
    GLuint s = glCreateShader(que);
    const char *t = leer(ruta);
    glShaderSource(s, 1, &t, 0);
    glCompileShader(s);
    GLint bien;
    glGetShaderiv(s, GL_COMPILE_STATUS, &bien);
    if (!bien) {
        char registro[1024];
        glGetShaderInfoLog(s, sizeof registro, 0, registro);
        fprintf(stderr, "%s: %s\n", ruta, registro);
        exit(1);
    }
    return s;
}

int main(int c, char **v) {
    if (c != 3) return 2;
    PFNEGLGETPLATFORMDISPLAYEXTPROC pedir = (void *)eglGetProcAddress("eglGetPlatformDisplayEXT");
    EGLDisplay d = pedir(EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, 0);
    if (!eglInitialize(d, 0, 0)) { fprintf(stderr, "sin EGL: %x\n", eglGetError()); return 1; }
    eglBindAPI(EGL_OPENGL_ES_API);
    EGLint pide[] = {EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE};
    EGLContext x = eglCreateContext(d, EGL_NO_CONFIG_KHR, EGL_NO_CONTEXT, pide);
    if (!x || !eglMakeCurrent(d, EGL_NO_SURFACE, EGL_NO_SURFACE, x)) { fprintf(stderr, "sin contexto: %x\n", eglGetError()); return 1; }
    fprintf(stderr, "%s\n", glGetString(GL_RENDERER));

    GLuint p = glCreateProgram();
    glAttachShader(p, armar(GL_VERTEX_SHADER, v[1]));
    glAttachShader(p, armar(GL_FRAGMENT_SHADER, v[2]));
    glBindAttribLocation(p, 0, "posicion");
    glBindAttribLocation(p, 1, "color");
    glBindAttribLocation(p, 2, "textura");
    glLinkProgram(p);
    glUseProgram(p);

    GLuint destino, cuadro, imagenes[2];
    glGenTextures(1, &destino);
    glBindTexture(GL_TEXTURE_2D, destino);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, 256, 256, 0, GL_RGBA, GL_UNSIGNED_BYTE, 0);
    glGenFramebuffers(1, &cuadro);
    glBindFramebuffer(GL_FRAMEBUFFER, cuadro);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, destino, 0);
    glViewport(0, 0, 256, 256);
    glGenTextures(2, imagenes);
    for (int i = 0; i < 2; i++) {
        glActiveTexture(GL_TEXTURE0 + i);
        glBindTexture(GL_TEXTURE_2D, imagenes[i]);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, 64, 64, 0, GL_RGBA, GL_UNSIGNED_BYTE, 0);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    }
    const char *nombres[] = {"imagen", "luma", "croma"};
    int unidades[] = {0, 0, 1};
    for (int i = 0; i < 3; i++) {
        GLint u = glGetUniformLocation(p, nombres[i]);
        if (u >= 0) glUniform1i(u, unidades[i]);
    }
    // Números reconocibles para hallar dónde quedan las constantes.
    float matriz[16];
    for (int i = 0; i < 16; i++) matriz[i] = 101 + i;
    GLint u = glGetUniformLocation(p, "matriz");
    if (u >= 0) glUniformMatrix4fv(u, 1, GL_FALSE, matriz);
    u = glGetUniformLocation(p, "tinte");
    if (u >= 0) glUniform4f(u, 201, 202, 203, 204);

    static const float datos[30] = {0};
    glVertexAttribPointer(0, 4, GL_FLOAT, GL_FALSE, 40, datos);
    glVertexAttribPointer(1, 4, GL_FLOAT, GL_FALSE, 40, datos + 4);
    glVertexAttribPointer(2, 2, GL_FLOAT, GL_FALSE, 40, datos + 8);
    for (int i = 0; i < 3; i++) glEnableVertexAttribArray(i);
    glEnable(GL_BLEND);
    glBlendFunc(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
    // Varias veces: desde la segunda, las memorias ya tienen dirección.
    for (int i = 0; i < 4; i++) {
        glDrawArrays(GL_TRIANGLES, 0, 3);
        glFinish();
    }
    return 0;
}
