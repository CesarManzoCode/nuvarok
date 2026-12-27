---
id: puente-bluetooth
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/puente-bluetooth
depende_de: [bluetooth-pila]
decisiones: [D-029, D-061]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores-comun/puente-bluetooth/src/lib.rs#Mensaje
    huella: ""
    motivo: "Los primeros 4 bytes de lo que manda el servicio son el número del mensaje y deben ser menores que 2^31: el núcleo usa el bit alto para casar las respuestas de `llamar`."
---

# puente-bluetooth

## Qué hace y qué promete

Los mensajes entre el servicio `bluetooth` y el módulo de `sonido` que maneja
las tarjetas de audio que él publica (A2DP, HFP y LE Audio). Los de entrada usan
`hid::bluetooth` y la red personal va por las interfaces de `red`. Van por el
canal que abre el administrador: el módulo pide con `llamar` o manda sin
respuesta con `responder(0, …)`, y el servicio avisa con `escribir`.

## Se toca libremente
- Mensajes nuevos con números nuevos.

## No tocar sin revisar
- El número del mensaje como primer `u32` menor que 2^31: el bit alto casa las
  respuestas en el núcleo.

## Dónde tener más cuidado
- Cambiar un mensaje obliga a cambiar a la vez el servicio y el módulo.

## Lo que falta
Nada propio.

## Pruebas
Ninguna.
