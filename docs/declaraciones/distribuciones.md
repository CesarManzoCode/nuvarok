---
id: distribuciones
tipo: declaracion
capa: pieza
codigo: usuario/distribuciones
depende_de: [comun, biblioteca, entorno, archivos, red, cripto, linux]
decisiones: [D-008, D-011, D-028, D-029, D-034, D-035, D-044, D-057, D-060]
errores: [E-276]
zonas_protegidas:
  - ruta: usuario/distribuciones/src/catalogo.rs#CATALOGO
    huella: ""
    motivo: "Las claves y huellas fijadas son de donde sale la confianza en todo lo que se instala (I-056)."
  - ruta: usuario/distribuciones/src/arbol.rs#resolver
    huella: ""
    motivo: "Impide que una imagen escriba fuera de su raíz: un enlace absoluto, seguido por archivos, apunta a lo de Nuvarok."
  - ruta: usuario/distribuciones/src/servicio.rs#instalar
    huella: ""
    motivo: "La guarda de un segundo gestor (D-028)."
  - ruta: usuario/distribuciones/src/servicio.rs#quitar
    huella: ""
    motivo: "Quitar pide SISTEMA."
---

# distribuciones

## Qué hace y qué promete
Descarga, instala y quita distribuciones de Linux (D-034, D-044); contrato en `usuario/entorno/src/distribuciones.rs`.
Catálogo como datos: Arch (imagen de arranque), Debian estable (esenciales, requeridos y apt) y Fedora (imagen de
contenedor).

- Mensaje inicial: `distribuciones`, `archivos` (del dueño), `red`, `ancla` y `configuracion`.
- La primera es libre; con otra lista o en curso, instalar pide `GESTORES`. Quitar pide `SISTEMA`.
- Todo se verifica con una firma cuya huella está fijada en el código (I-056); HTTPS y las sumas sin firma no bastan.
- Se arma en `/linux/<id>.nueva` y se renombra al final. `/linux/<id>.conf` (`nombre`, `gestor`, `estado`, `path`,
  `instalada`, `al_estrenar` repetible) queda en `instalando` hasta terminar: cancelar, cortarse la red o apagar deja
  `AMedias`, e instalar de nuevo empieza de cero. Lo descargado se conserva en `/linux/<id>.descargas` y se reanuda.
- Cancelar es `QUITAR` mientras está en curso; la deja a medias y un segundo `QUITAR` la borra.
- Al terminar la estrena y la prueba ([D-057](../decisiones/D-057.md)): se lo pide a la `linux` de la sesión, adjunta en `INSTALAR`, con una conexión que
  es root solo en `/linux/<id>` y que se revoca al acabar. Si no se puede, la distribución queda instalada y el avance
  acaba en `SinEstrenar` con el motivo completo.
- `al_estrenar` son las órdenes de la distribución que `linux` corre entonces como root: llavero de pacman y `sudo` en Arch;
  `/var/lib/nuvarok/estrenar.sh` (registrar y configurar con `dpkg`) en Debian, que trae `sudo` entre sus paquetes; `sudo` en Fedora si falta
  ([D-060](../decisiones/D-060.md)). El de Arch, probado en la máquina real el 2026-12-31; los de Debian y Fedora, sin probar.
- Deja `resolv.conf`, `hosts`, `hostname`, `LANG=C.UTF-8`, la zona de `hora.zona` y ningún enlace de `*.wants`.
- Un hilo por trabajo; el servicio sigue atendiendo.
- Lo descargado y lo desempaquetado se junta en trozos (128 y 256 KiB) antes de escribirlo; si la descarga se corta, lo
  juntado se escribe igual. A un archivo que ya nació con su dueño y grupo no se le cambian (2026-12-23, escrito, sin
  probar en la máquina real).

## Se toca libremente
`catalogo.rs` (espejos, descripciones), `ajustes.rs`, los textos de avance.

## No tocar sin revisar
- Claves de `claves/` y huellas: se cambian solo con dos fuentes oficiales y se anota en I-056.
- `arbol.rs`: todo lo del árbol nuevo se resuelve ahí; no se le da a `archivos` una ruta que pase por un enlace.
- Las dos guardas de `servicio.rs`.

## Dónde tener más cuidado
- `fuentes.rs` es el único archivo que toca `usuario/paquetes` y los atributos extendidos de `archivos`. Sus funciones
  contestan un error hasta que se enlacen: así no se instala nada.
- Sin atributos extendidos en el servicio de archivos, las capacidades de la imagen se pierden (se avisa al instalar).
- Los aparatos y tuberías de una imagen se omiten.
- Las claves caducan y Fedora estrena una por versión: una versión nueva pide agregar su clave.

## Pruebas
Ninguna automática todavía: se prueba instalando cada una en la máquina real.
