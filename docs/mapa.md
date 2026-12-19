# Mapa de la documentación

Punto de entrada. Quien llegue al proyecto, persona o IA, empieza aquí.

## Qué va en cada lugar

| Lugar | Qué guarda | Identificador |
|---|---|---|
| [vision/](vision/) | Visión y origen, principios y alcance | P-01… (principios) |
| [decisiones/](decisiones/) | Una hoja por decisión | D-001… |
| [declaraciones/](declaraciones/) | Una hoja por pieza del sistema | nombre de la pieza |
| [errores/](errores/) | Una hoja por error cometido | E-001… |
| [borrados/](borrados/) | Una hoja por cada cosa eliminada | B-001… |
| [investigacion/externa/](investigacion/externa/) | Lo aprendido de afuera: kernels, hardware, otros sistemas | I-001… |
| [investigacion/propia/](investigacion/propia/) | Lo aprendido por nosotros: mediciones, lo que funcionó o no, patrones de errores | I-001… (numeración compartida con externa) |
| [maquina/](maquina/) | Inventario del hardware de la máquina de César | — |

## Reglas

1. **Nada cambia en silencio.** Lo viejo se marca como reemplazado y se enlaza a lo nuevo. Lo que se elimina se registra en `borrados/`.
2. **Cada dato vive en un solo lugar.** En los demás solo se enlaza.
3. **Se enlaza por identificador**, nunca por nada propio de la herramienta de versiones ([D-039](decisiones/D-039.md)).
4. **Solo lo que César dijo, aprobó u ordenó decidir** entra como decisión. Lo que propone Claude se queda en la conversación hasta que César lo apruebe.
5. **Lo ya decidido se cita, no se vuelve a proponer** ([E-001](errores/E-001.md)).
6. **Cada error deja su lección donde se va a necesitar:** además de su hoja en `errores/`, se actualiza la declaración de la pieza afectada.
7. **La investigación crece.** Lo que resulta falso se marca como tal y se explica; no se borra en silencio. Su estado es `inicial`, `en curso` o `madura`.
8. **Fechas absolutas** (2026-12-18), nunca relativas.

## Formato de cada hoja

Cada hoja empieza con un encabezado de datos entre líneas `---`, con formato fijo para que lo lean igual una persona, la IA y la comprobación automática.

**Decisión** (`decisiones/D-xxx.md`)
```
---
id: D-xxx
tipo: decision
titulo:
fecha: AAAA-MM-DD
autor: César
estado: vigente | reemplazada
reemplaza: []
reemplazada_por: []
relacionadas: []
---
```
Secciones: Decisión · Por qué · Reemplaza (si aplica) · Origen. Las relacionadas dicen qué más se toca si se cambia esta decisión.

**Declaración** (`declaraciones/<pieza>.md`): ver [la plantilla](declaraciones/_plantilla.md).

**Error** (`errores/E-xxx.md`)
```
---
id: E-xxx
tipo: error
titulo:
fecha: AAAA-MM-DD
cometido_por:
relacionadas: []
declaraciones: []
---
```
Secciones: Qué pasó · Causa real · Cómo se detectó · Cómo evitarlo.

**Borrado** (`borrados/B-xxx.md`)
```
---
id: B-xxx
tipo: borrado
titulo:
fecha: AAAA-MM-DD
ordenado_por:
relacionadas: []
---
```
Secciones: Qué se borró · Por qué · Qué dependía de eso.

**Investigación** (`investigacion/<externa|propia>/I-xxx.md`)
```
---
id: I-xxx
tipo: investigacion
origen: externa | propia
titulo:
estado: inicial | en curso | madura
fecha_inicio: AAAA-MM-DD
ultima_revision: AAAA-MM-DD
alimenta: []
---
```
Secciones: Pregunta · Lo encontrado hasta ahora · Por investigar · Fuentes.

## Comprobación automática y pruebas

Definidas en [D-037](decisiones/D-037.md), opcionales y apagadas por defecto ([D-038](decisiones/D-038.md)), y ligeras ([D-040](decisiones/D-040.md)). Es un programa propio, en Rust, que vive en el proyecto y no depende de la herramienta de versiones. Revisa:

1. **Dependencias reales contra declaradas.** Si una pieza usa otra que no declaró en `depende_de`, se detiene la construcción. Si declaró una que ya no usa, avisa.
2. **Zonas protegidas.** Cada zona protegida guarda en su declaración una huella de su contenido. Si el código cambia y la huella no, avisa que se tocó una zona protegida sin revisar.
3. **Parejas.** Cada pieza de código tiene declaración y cada declaración tiene código.
4. **Enlaces.** Todo identificador mencionado existe; ninguna decisión vigente se apoya en una reemplazada sin decirlo; si una decisión menciona una pieza, la declaración de la pieza menciona la decisión.
5. **"Qué depende de mí" se calcula solo** a partir de los `depende_de` de las demás piezas; no se escribe a mano.

Las pruebas automáticas arrancan cada pieza y verifican que cumple lo que promete en su declaración.
