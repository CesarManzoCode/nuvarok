---
id: ctl-plataforma-huella-nextbiometrics
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-nextbiometrics
depende_de: [lector-huella, huella, controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-nextbiometrics

Los sensores NextBiometrics NB-1010-U y NB-2020-U. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `298d:1010` y `298d:2020`. El controlador entrega imágenes; [lector-huella](lector-huella.md) registra, verifica e identifica con [huella](huella.md). La huella es la plantilla: se guarda fuera (Exportar e Importar).

- Espera el dedo y lee la imagen de 256x180.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- El umbral de coincidencia no está medido con este sensor (ver [huella](huella.md)).

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Probarlo con el aparato.
