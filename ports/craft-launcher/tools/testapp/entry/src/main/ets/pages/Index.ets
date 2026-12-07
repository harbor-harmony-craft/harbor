@Entry
@Component
struct Index {
  build() {
    Column() {
      Text('Harbor test app')
        .fontSize(28)
    }
    .width('100%')
    .height('100%')
    .justifyContent(FlexAlign.Center)
  }
}
