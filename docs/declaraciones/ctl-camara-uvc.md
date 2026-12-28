---
id: ctl-camara-uvc
tipo: declaracion
capa: pieza
codigo: usuario/controladores/camara/uvc
depende_de: [controlador, camara, usb, usb-anfitrion, biblioteca]
decisiones: [D-011, D-029, D-035]
errores: [E-314]
zonas_protegidas:
  - ruta: usuario/controladores/camara/uvc/src/flujo.rs#cabecera
    huella: ""
    motivo: "Separa los cuadros por el bit FID y el fin EOF. Un cambio parece andar con una cámara y parte o pega cuadros con otra."
  - ruta: usuario/controladores/camara/uvc/src/flujo.rs#arreglar
    huella: ""
    motivo: "Cada corrección es por cámaras que contestan mal la negociación; quitar una deja a esas sin imagen y las demás no lo muestran."
  - ruta: usuario/controladores/camara/uvc/src/flujo.rs#detener
    huella: ""
    motivo: "Cancela y recoge las transferencias antes de soltar el ancho de banda; en masivo, `despejar` es lo que para a la cámara."
---

# ctl-camara-uvc

Módulo de la clase de video USB (UVC 1.0 a 1.5) de la familia `camara`: cámaras web, de
portátil, capturadoras, infrarrojas y de profundidad que hablan la clase.
Investigación: [I-107](../investigacion/externa/I-107.md).

## Qué hace y qué promete

### Partes
| Archivo | Para qué |
|---|---|
| `descriptores` | unidades y terminales, formatos, cuadros y tamaños de foto |
| `controles` | cada control con su unidad y selector, extensiones del fabricante |
| `flujo` | negociación, ancho de banda, transferencias, armado de cuadros, foto fija |
| `camara` | las cámaras de la función, avisos de estado, energía, retiro |
| `rarezas` | los aparatos que se apartan de la especificación, por fabricante y producto |

- Se toma por la interfaz de control de video (clase 0x0e, subclase 1) y por las pocas que
  hablan la clase como «de fabricante». Cada interfaz de flujo de entrada es una cámara.
- Isócrono (la menor alternativa que da lo negociado) y masivo. Marca de cada cuadro:
  reloj monotónico del equipo al llegar su primera carga.
- Un cuadro sin terminar, con error o más corto que lo que debe sale marcado como defectuoso.
  Sin búfer libre, el cuadro se pierde y se cuenta.
- Controles de la unidad de proceso y de la terminal de cámara con su rango preguntado al
  aparato; el emisor infrarrojo por la extensión de Microsoft; cualquier otra extensión se
  ofrece cruda (unidad, GUID y selectores).
- Avisos del punto de interrupción: botón, obturador y cambios de controles.
- Foto fija de los métodos 2 y 3: con el flujo en marcha se dispara sobre él; sin él, abre
  uno propio, deja pasar tres cuadros, dispara y lo cierra. Si en 4 s no sale, lo dice. En el
  3 la foto llega por su punto bulk mientras el video sigue; si falla se le manda abortar.
- H.264 con descriptores propios de la clase (0x13 y 0x14) y basado en cuadros. Se pide como
  archivo con cuadros I y P, que todo aparato da.
- Formatos sin cuadros (MPEG-2 TS, DV y basados en flujo) se ofrecen como modos sin medidas:
  MPEG-2 TS y los de flujo salen un búfer cada vez que se llena (del TS se quita el relleno
  entre paquetes); los códigos son los de V4L2 (`MPEG`, `dvsd`).
- Energía: al suspender para los flujos y suspende el puerto; al reanudar comprueba que
  conteste, reinicia el puerto si no (o si la cámara lo necesita) y repone los controles.
- Ocho errores de transferencia seguidos paran el flujo y lo dicen.

## Se toca libremente
La tabla de rarezas (agregar aparatos), los nombres de formatos y el texto de `describir`.

## No tocar sin revisar
- `flujo.rs#cabecera`: separa los cuadros; las variantes (sin FID, MJPEG sin EOF, iSight)
  dependen de su orden.
- `flujo.rs#arreglar`: las correcciones de la negociación.
- `flujo.rs#detener`: el orden de soltar un flujo.

## Dónde tener más cuidado
- Todo descriptor y carga viene del aparato: nada se indexa sin comprobar el largo.
- Lo que va en vuelo comparte la zona del controlador USB: no pasar de `EN_VUELO`.
- Un flujo propio de foto ocupa la cámara hasta 4 s: en ese rato otro modo recibe `Lleno`.

## Pruebas
No hay pruebas automáticas. A mano, con una cámara conectada: que `camaras` la liste con sus
modos; capturar en MJPEG y en YUY2; mover brillo y exposición; desenchufarla capturando;
suspender y reanudar con un flujo abierto.

## Lo que falta
- Los relojes del aparato (PTS y SCR) no se convierten: la marca es la de llegada.
- Unidad de codificación (tasa de bits, control de tasa, pedir un cuadro clave) y sus
  controles.
- H.264 de varias codificaciones a la vez (0x15), SVC y MVC.
- VP8.
- Los formatos sin cuadros no se han visto en un aparato, y ningún programa propio los
  muestra: la televisión por una capturadora con TS no pasa por la ventana de TV.
- Salida de video (cámaras que reciben imagen).
- Contraste automático y región de interés.
- Los controles de motor propios de Logitech se ven solo como extensión cruda.
- Un obturador que no pasa por la cámara (línea GPIO de la placa) no se avisa.
