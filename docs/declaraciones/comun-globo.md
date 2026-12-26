---
id: comun-globo
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/globo/
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-021, D-061]
errores: []
zonas_protegidas: []
---

# comun-globo

## Qué hace y qué promete
La memoria que un huésped presta a su anfitrión, común a los globos de cada uno. `Globo::{nuevo, paginas, disponibles, reservar, guardar, sacar, sacar_en, vaciar}` y `Bloque::{paginas, marcos, direccion_fisica}`.

- Las páginas son del dominio sin traducción: la dirección de bus es la física.
- Nunca deja libre menos de 256 MiB o 1/16 de la memoria (lo mayor).

## Se toca libremente
El margen.

## No tocar sin revisar
- Un bloque solo se suelta cuando el anfitrión ya no lo cuenta como suyo.

## Lo que falta
- No mueve ni compacta páginas: si la memoria libre está fragmentada, presta bloques más chicos.
- No devuelve memoria solo cuando el huésped se queda sin ella: eso necesita que el núcleo avise.

## Pruebas
Ninguna: hace falta un anfitrión.
