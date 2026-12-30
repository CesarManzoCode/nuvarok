---
id: catalogo
tipo: declaracion
capa: pieza
codigo: usuario/catalogo
depende_de: [comun, biblioteca, controlador, disco, usb, fat, paquetes, empaquetar-controladores]
decisiones: [D-017, D-021, D-029, D-031, D-035, D-061]
errores: [E-479]
zonas_protegidas: []
---

# catalogo

Servicio (`catalogo.elf`) que dice qué módulo de [controlador](controlador.md) le toca
a cada aparato y entrega los módulos y su firmware. Investigación:
[I-057](../investigacion/externa/I-057.md).

## Qué hace y qué promete
Además de fabricante, producto y clase, una regla puede pedir el uso de las colecciones HID
(`Regla::usb_hid_sensores`), que el bus anota en la identidad al publicar.


### De dónde lee
- `ARRANQUE.PAQ`: se lo da `inicio` en su mensaje inicial. Trae el índice de todos los
  controladores y los módulos con que se llega al medio de arranque.
- `CONTROLADORES.PAQ` (y `.P01`…), en `\NUVAROK` de la partición de la que se arrancó:
  la USB o el disco donde se instaló. Lo busca cuando `inicio` le da la conexión con
  `disco` y con `usb`. Si esa partición no aparece, sirve cualquier otra de sistema EFI
  que tenga uno de la misma construcción.
- Lo que se pide antes **espera**. Deja de esperar 30 s después de que `inicio` dice que
  no hay más fuentes (`FIN`).
- Lo reabre en cada tanda: la USB se puede haber quitado o el sistema, actualizado.

### Protocolo (`controlador::catalogo`)
Petición y respuesta empiezan con dos `u32`. La respuesta: estado (0 o `-(Error)`, con el
texto del fallo detrás) y un valor.

| Operación | Contesta |
|---|---|
| `CONSULTAR` (1) | los módulos que sirven para una `Identidad`, el mejor primero; nunca espera |
| `MODULO` (2), `FIRMWARE` (3) | una memoria de solo lectura, ya descomprimida, y su largo. `SIN_ESPERA`: `DebeEsperar` si el paquete no está abierto |
| `CONECTAR` (4) | otra conexión |
| `ABRIR` (5), `FIN` (6) | dónde buscar; solo por la primera conexión, la de `inicio` |
| `ESTADO` (7) | lo que sabe, en texto, y si abrió el paquete |

El cliente recuerda lo contestado por `CONSULTAR` para cada identidad ([E-479](../errores/E-479.md); 2026-12-30, compila, sin probar en la máquina real):
vale porque el índice se pone una sola vez.

Un contenido que no está da `NoEncontrado` y dice cuál: no estaba en la máquina que
armó los paquetes, o ningún módulo lo declara.

### Hilos
El principal contesta `CONSULTAR` en el acto; `arranque` descomprime lo de
`ARRANQUE.PAQ`; `medio` busca y lee el otro. Van aparte porque el disco del que lee
`medio` puede necesitar un módulo que entrega `arranque`.

## Se toca libremente
Los plazos y los textos.

## No tocar sin revisar
Que `CONSULTAR` y `ARRANQUE.PAQ` nunca esperen al medio: el arranque se trabaría.

## Dónde tener más cuidado
Los dos paquetes y los programas tienen que ser de la misma construcción (huella). Al
actualizar el sistema en uso, lo que se pida al catálogo hasta reiniciar falla y lo dice.

### Lo que falta
- No guarda en memoria lo ya leído: cada pedido vuelve al medio.
- Solo comprueba la suma del índice; de cada contenido, su largo y lo que revise su
  descompresor.

## Pruebas
Dos secciones de [inicio](inicio.md): qué módulo toca a cada aparato y qué contesta a lo
que no existe; y, con los discos dados, el módulo de cada aparato, que empiece como un ELF
y no se pueda escribir. Sin probar en la máquina real.
