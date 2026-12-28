---
id: xen-anillo
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/xen-anillo
depende_de: [controlador]
decisiones: [D-011, D-017, D-021]
errores: []
zonas_protegidas: []
---

# xen-anillo

El lado del huésped de un anillo compartido de Xen (una página de pedidos y respuestas),
para los controladores de red y de disco. Fuentes: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Pone pedidos, publica diciendo si hay que avisar y saca respuestas copiándolas.
- No acepta más respuestas que pedidos hechos.

## Dónde tener más cuidado
- El dorso puede cambiar la página en cualquier momento: cada respuesta se copia antes de
  mirarla.

### Lo que falta
- Anillos de más de una página.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
