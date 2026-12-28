---
id: ctl-plataforma-huella-realtek
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-realtek
depende_de: [lector-huella, controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-realtek

Los lectores de Realtek que comparan en el chip. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `0bda:5813`, `0bda:5816`, `2541:fa03`, `3274:9003`. Las huellas viven en el lector; identifica cada una un bloque que el servicio puede exportar e importar.

- Registrar (8 tomas), verificar, identificar, listar y borrar; no registra un dedo que ya está.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- La capacidad la dice el lector.

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Probarlo con el aparato.
