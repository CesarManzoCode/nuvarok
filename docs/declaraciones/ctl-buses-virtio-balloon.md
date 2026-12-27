---
id: ctl-buses-virtio-balloon
tipo: declaracion
capa: pieza
codigo: usuario/controladores/buses/virtio-balloon/
depende_de: [biblioteca, controlador, comun-virtio, comun-globo]
decisiones: [D-011, D-021, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-buses-virtio-balloon

## Qué hace y qué promete
El globo virtio (virtio 1.3, 5.5). Presta o recupera páginas según `num_pages`, escribe `actual` y contesta las estadísticas de memoria libre, total y disponible. Fuentes: [I-084](../investigacion/externa/I-084.md).

## Se toca libremente
Los plazos.

## No tocar sin revisar
- Antes de usar una página recuperada, el anfitrión la saca de su cuenta.
- Primero se reinicia el aparato y después se suelta la memoria.

## Dónde tener más cuidado
- Se presta un bloque por aviso, para no tener ocupado el hilo del servicio.

## Lo que falta
- `DEFLATE_ON_OOM`: no se acepta; el núcleo no avisa cuando falta memoria.
- `FREE_PAGE_HINT`, `PAGE_REPORTING` y `PAGE_POISON`.
- Las demás estadísticas (intercambio, fallos de página, cachés).

## Pruebas
Ninguna: hace falta un anfitrión virtio.
