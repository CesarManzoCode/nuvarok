---
id: camara
tipo: declaracion
capa: pieza
codigo: usuario/camara
depende_de: [comun, biblioteca, administrador, controlador, catalogo, anfitrion, aparatos, energia]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-031, D-035, D-061]
errores: [E-314, E-389, E-420]
zonas_protegidas:
  - ruta: usuario/camara/src/servicio.rs#permitir
    huella: ""
    motivo: "Aplica los permisos del dueño. Saltarlo en una operación que abre, fotografía, mueve controles o sintoniza deja que un programa use la cámara sin que el dueño pueda impedirlo."
  - ruta: usuario/camara/src/camaras.rs#encender
    huella: ""
    motivo: "Orden de encendido de una cámara de portátil: energía, sensor, modo, receptor, transmisión, luz; `apagar` lo deshace al revés. Cambiarlo puede dejar un sensor sin reloj cuando se le habla o un receptor que se arma con datos ya en el enlace."
---

# camara

Servicio de cámaras, capturadoras y sintonizadores de TV (`camara.elf`, crate `camara`).
Carga sus módulos (familia `camara` de [controlador](controlador.md)) con el gestor común.
Investigación: [I-107](../investigacion/externa/I-107.md).

## Qué hace y qué promete

### Partes
| Archivo | Para qué |
|---|---|
| `servicio` | el bucle: aparatos, clientes, permisos, energía |
| `camaras` | las cámaras de los programas, sus capturas, flujos y fotos |
| `tv` | sintonizadores, tablas del múltiplex y reparto del transporte |
| `teclas` | los mandos a distancia, publicados para [entrada](entrada.md) |
| `imagen`, `mjpeg` | conversión de formatos y decodificador JPEG propio |
| `crudo` | revelado de sensores Bayer y sus automáticos |
| `ts` | paquetes de 188 bytes, PAT, PMT, SDT y VCT |
| `permisos`, `protocolo`, `cliente` | reglas del dueño, mensajes y el lado del programa |

### Cuándo corre
Si la lista tiene un aparato que el catálogo da a la familia `camara`, o cuando un programa
le habla (`Cuando::ConAparatoOPedido` en [anfitrion](anfitrion.md)).

### Mandos a distancia
Si un sintonizador tiene mando, publica en el [administrador](administrador.md) un aparato
del bus `teclas-remotas`; lo toma `entrada` con [ctl-entrada-remoto](ctl-entrada-remoto.md)
y recibe cada tecla en un mensaje de cinco octetos (página, uso, apretada). Al irse el
sintonizador se suelta lo apretado y, sin ninguno con mando, se retira.

### La placa
Lee una vez el SMBIOS con el recurso ACPI (`RECURSOS`) y lo pasa a quien da energía a un
sensor. En los modelos con un sensor montado al revés que no lo dicen, declara 180°; a todo
sensor crudo que declare 180° le gira la imagen convertida (la cruda sale como llega).

### Cámaras
- Una es la que un controlador da entera (UVC) o la que se arma con un sensor, el receptor
  que tiene su puerto, quien da energía a lo que el sensor nombra en `_DEP` y el motor de
  enfoque de su mismo aparato del ACPI, si lo hay. Su número se conserva mientras exista.
- El motor de enfoque se prepara con el sensor encendido; si no contesta, la cámara sirve
  con el foco de fábrica y se dice. Vuelve al reposo antes de cortar la energía.
- Formatos: la cámara da los suyos y, además, YUY2, NV12, I420, BGRX, RGB24 y gris de todo
  lo que se sabe leer (YUY2, UYVY, NV12, NV21, I420, YV12, RGB, BGR, grises, MJPEG, Bayer).
  H.264 y H.265 se entregan como llegan. La salida se reduce, nunca se agranda.
- Varios programas comparten una captura; cada uno recibe su conversión y su tamaño en sus
  propios búferes, de solo lectura. El que no devuelve a tiempo pierde cuadros, no detiene a
  los demás. La captura la fija el primero: a otro que pida lo que no sale de ella, `Ocupado`.
- Foto: la del aparato si la cámara tiene `fotos` en ese formato; si no, un cuadro del flujo
  tras dejar pasar unos cuantos (más en un sensor crudo, para que asienten sus automáticos).
- Sensor crudo: nivel de negro, balance por mundo gris, gamma, exposición y ganancia
  automáticas y enfoque por contraste si hay motor. Fijar a mano un control apaga su automático.

### Televisión
- Quien está escuchando un sintonizador lo conserva: otro que pida otro canal recibe `Ocupado`.
- `PROGRAMAS` contesta `DebeEsperar` mientras juntan las tablas (hasta 10 s).
- Cada programa recibe un programa del múltiplex, una lista de PID o todo; al aparato se le
  pide filtrar la unión. Sin nadie escuchando, se deja de emitir.

`camara::audio` es la biblioteca con la que quien reproduce decodifica el sonido, a PCM de
16 bits en estéreo: MPEG capa II (ISO 11172-3, con las frecuencias bajas de 13818-3) y AC-3
(ATSC A/52, mezclado a dos canales y con su `dynrng`); busca las tramas en el flujo
elemental, así que entra cortado como llegue (2026-12-28, escrito, sin compilar ni probar).

### Permisos
Lo que configura el sistema (`camara.*`, `television.*`) manda sobre lo guardado por el
dueño; las decisiones tomadas en caliente se guardan por el almacén de `archivos`. El canal
inicial es el del dueño. `CONECTAR` abre una conexión con nombre de programa;
`FIJAR_PERMISO` da `Permitir`, `Negar` o `Preguntar` por programa y por clase (cámaras,
televisión), o para los demás. Sin decisión: se permite, salvo al intérprete y a las
aplicaciones, que hacen lo que les pida quien los lance: con ellos se pregunta la primera
vez. Con `Preguntar` el programa recibe `DebeEsperar` (con alguien mirando) o `SinDerechos`,
con un texto que dice por quién hay que decidir (`permisos::quien_pregunta`), y el dueño un
`PEDIDO_PERMISO`.

Nadie es el dueño por su nombre ([E-389](../errores/E-389.md)): a cada programa se le da la
conexión con el suyo, y al intérprete o las aplicaciones lanzados por otro programa, con el
de ese otro. La del dueño la entrega `sistema` solo con el super sudo levantado, marcada, y
la quita (`REVOCAR`) al bajarse; una marcada no cambia el almacén, ni las reglas de la
configuración, ni delega.
`Negar` corta lo que ese programa tenga abierto. El dueño suscrito recibe `EN_USO`.

`PUERTA_ISP` (solo el dueño sin marca) le da el canal al ISP de la gráfica, que pasa a los
controladores que lo esperan (`quiere_puerta_isp`). Además atiende la petición corta de
`entorno::llamar::CONECTAR`, por la que `inicio` une la conexión que ya repartió
([E-390](../errores/E-390.md)).

### Energía y retiro
Al dormir se paran capturas y emisión, y después cada controlador; al despertar al revés, con
los mismos búferes. Lo que no vuelve se cierra con un suceso `FALLO`. Un aparato que se va
cierra lo suyo igual y el gestor lo reintenta.

## Lo que falta
- Ningún aviso fuera de la aplicación de cámara de que una cámara está en uso, y la pregunta
  de permiso solo se le hace a quien está delante del intérprete o de esa aplicación; a
  otro programa configurado en `preguntar` se le contesta con `super-sudo camara permitir`.
- Un programa de Linux usa las cámaras como `linux:<nombre>`, lo lance quien lo lance.
- MJPEG: solo JPEG base de 8 bits; uno progresivo o aritmético cuenta como cuadro defectuoso.
- H.264 y H.265 no se decodifican.
- Revelado sin reducción de ruido, sin corrección de lente ni matriz de color por sensor.
  Va en el procesador; a resoluciones grandes puede no alcanzar los cuadros del modo.
- Televisión: se leen programas y nombres; no la guía (EIT), ni teletexto, subtítulos o
  descifrado. Quien quiera esos datos pide sus PID.
- Audio de televisión: AAC (ADTS o LATM) y E-AC-3 no se decodifican; no se elige entre los
  audios de un programa (idiomas, descripción): suena el primero que se sepa; el AC-3 no
  se entrega en sus 5.1 canales ni sin decodificar a un receptor; la comprobación CRC del
  MPEG capa II no se mira.
- La cámara de los portátiles AMD con ISP4: su módulo está escrito
  ([ctl-camara-isp4](ctl-camara-isp4.md)) y el canal hasta la gráfica también, pero el
  controlador de video de AMD no ofrece todavía el ISP.
- Nombres DVB en otras tablas de caracteres que Latin-1 y UTF-8 salen aproximados.

## Se toca libremente
La conversión, el revelado, los automáticos y el protocolo (cambiando a la vez `cliente`).

## No tocar sin revisar
`servicio.rs#permitir` y `camaras.rs#encender` (arriba).

## Dónde tener más cuidado
Todo lo que llega de un aparato o de la antena es dato no confiable: largos, desplazamientos
e índices se comprueban (`mjpeg`, `ts`, `imagen`, `crudo`).

## Pruebas
Ninguna: sin compilar ni probar en hardware.
