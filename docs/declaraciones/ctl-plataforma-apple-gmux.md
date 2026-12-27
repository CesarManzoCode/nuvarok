---
id: ctl-plataforma-apple-gmux
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/apple-gmux
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-apple-gmux

## Qué hace y qué promete
El gmux de los MacBook Pro con dos gráficas: brillo, gráfica que maneja la pantalla y corriente de la dedicada. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, registros, números de función y bits: son del hardware o del firmware y están cotejados en I-116.

## Dónde tener más cuidado
Antes de cambiar de gráfica o apagar la dedicada se pide a [sistema](sistema.md) que compruebe que la de destino está en marcha y que la otra no lleva monitores; si no, se niega y se dice. Tras cambiar se comprueba que la pantalla interna tenga imagen y, si no o si nadie contesta, se vuelve a la anterior. La integrada se reconoce porque su nombre dice «Intel».

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-27).

## Lo que falta
- El de memoria (16 bytes en el recurso que el ACPI declara de 8) no se ha probado, como ninguno.
- En los equipos con dos gráficas NVIDIA no se sabe cuál es la integrada: el cambio se niega.
- Leer si la dedicada tiene corriente.
- Que la familia de vídeo mueva la imagen a la gráfica de destino por sí misma: aquí solo se comprueba.
