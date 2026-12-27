---
id: ctl-plataforma-huella-elan
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-elan
depende_de: [lector-huella, huella, controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-elan

Los lectores de ELAN: los que comparan en el chip y los de deslizar que dan la imagen, por USB o por SPI. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `04f3:*` de la lista de reglas; SPI `ELAN7001` y `ELAN70A1` (ACPI).

- Comparan en el chip (`04f3:0c7d` a `0cb6`): registrar, verificar, identificar, listar y borrar.
- USB de imagen (`0903` a `0c6e`) y SPI: tiras que se juntan en una imagen; compara el equipo.
- SPI: reconoce el sensor, lo calibra, toma el fondo sin dedo y junta las tiras; prueba los dos ejes y toma el que mejor encaja.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- En SPI el sensor se calibra al arrancar: con un dedo puesto falla y dice que se quite.
- El umbral de coincidencia no está medido con este sensor (ver [huella](huella.md)).

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- SPI: el reinicio físico del sensor lo hace el panel táctil por HID (informe de función `0x0e`); este módulo no alcanza ese aparato y solo reinicia por SPI (`0x31`). Si el sensor queda colgado, la calibración falla con su error.
- Probarlo con el aparato.
